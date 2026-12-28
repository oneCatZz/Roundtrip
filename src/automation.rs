//! Local environment policies, group login and synchronous request hooks.
use crate::{
    app::Roundtrip,
    http::{self, Response},
    model::{self, AuthKind, Endpoint, Pair, Protocol, Vars},
    net::Net,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Safety {
    pub color: usize,
    pub mode: usize,
}

impl Safety {
    pub fn infer(name: &str) -> Self {
        let name = name.to_lowercase();
        let production = name.contains("生产") || name.contains("线上") ||
            name.split(|c: char| !c.is_ascii_alphanumeric()).any(|s| matches!(s, "prod" | "production" | "prd" | "live"));
        if production {
            Self { color: 4, mode: 1 }
        } else if name.contains("预发") || name.contains("stag") {
            Self { color: 3, mode: 0 }
        } else if name.contains("测试") || name.contains("test") {
            Self { color: 2, mode: 0 }
        } else if name.contains("本地") || name.contains("local") {
            Self { color: 1, mode: 0 }
        } else {
            Self::default()
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GroupActions {
    pub refresh: bool,
    pub login: String,
    pub path: String,
    pub before: String,
    pub after: String,
}

impl GroupActions {
    pub fn token_key<'a>(&self, secret: &'a str) -> Result<&'a str, String> {
        secret.strip_prefix("{{").and_then(|s| s.strip_suffix("}}")).map(str::trim)
            .filter(|s| model::is_name(s) && model::is_secret(s))
            .ok_or_else(|| "自动刷新需要使用 {{token}} 一类的密钥变量".into())
    }

    pub fn login_endpoint<'a>(&self, ws: &'a crate::store::Workspace) -> Result<&'a Endpoint, String> {
        let login = ws.endpoints.iter().find(|e| !self.login.is_empty() && e.path == self.login)
            .ok_or("自动刷新的登录接口不存在，请重新选择")?;
        if login.endpoint.protocol != Protocol::Http || login.endpoint.auth.kind == AuthKind::OAuth2 {
            return Err("请选择不依赖 OAuth 的 HTTP 登录接口".into());
        }
        if !self.path.is_empty() && !self.path.starts_with('$') {
            return Err("令牌提取路径需要以 $ 开头".into());
        }
        Ok(&login.endpoint)
    }
}

pub fn safe(e: &Endpoint) -> bool {
    e.protocol == Protocol::Http && matches!(e.method.as_str(), "GET" | "HEAD" | "OPTIONS")
}

impl Roundtrip {
    pub fn env_name(&self) -> String {
        self.ws.envs.get(self.env_index()).map(|e| e.name.clone()).unwrap_or_default()
    }

    pub fn safety(&self) -> Safety {
        let name = self.env_name();
        self.settings.project().and_then(|p| p.environments.get(&name)).copied().unwrap_or_else(|| Safety::infer(&name))
    }

    pub fn scripts(&self, endpoint: &Endpoint) -> Result<Hooks, String> {
        let mut hooks = Hooks::default();
        let project = self.settings.project();
        let mut folder = endpoint.folder.as_str();
        while !folder.is_empty() {
            if let Some(group) = project.and_then(|p| p.automation.get(folder)) {
                hooks.before.push(group.before.clone());
                hooks.after.push(group.after.clone());
            }
            folder = folder.rsplit_once('/').map_or("", |(parent, _)| parent);
        }
        hooks.before.reverse();
        hooks.before.push(endpoint.before.clone());
        hooks.after.insert(0, endpoint.after.clone());
        hooks.before.retain(|s| !s.trim().is_empty());
        hooks.after.retain(|s| !s.trim().is_empty());
        if !(hooks.before.is_empty() && hooks.after.is_empty()) && !project.is_some_and(|p| p.allow_scripts) {
            return Err("项目脚本未授权，请在「脚本」页确认信任此项目".into());
        }
        Ok(hooks)
    }

    // Only the group that supplies the actual Bearer credentials can refresh them.
    pub fn refresh_for(&self, endpoint: &Endpoint) -> Result<Option<Refresh>, String> {
        if !safe(endpoint) || endpoint.auth.kind != AuthKind::Inherit || self.safety().mode == 2 {
            return Ok(None);
        }
        let Some((folder, AuthKind::Bearer)) = self.ws.auth_from(&endpoint.folder) else { return Ok(None) };
        let Some(config) = self.settings.project().and_then(|p| p.automation.get(&folder)).filter(|a| a.refresh) else { return Ok(None) };
        let group = self.ws.group(&folder);
        let login = config.login_endpoint(&self.ws)?;
        if login.folder == endpoint.folder && login.name == endpoint.name {
            return Ok(None);
        }
        let key = config.token_key(&group.auth.secret)?;
        let mut login = login.clone();
        if login.auth.kind == AuthKind::Inherit {
            login.auth.kind = AuthKind::None;
        }
        let login = self.ws.resolve(&login);
        Ok(Some(Refresh { login, key: key.into(), path: config.path.clone() }))
    }
}

pub struct Refresh {
    pub login: Endpoint,
    pub key: String,
    path: String,
}

impl Refresh {
    pub fn expired(response: &Response) -> bool {
        if response.status == 401 { return true }
        if response.body.len() > crate::response::HANDLED { return false }
        serde_json::from_slice::<Value>(&response.body).ok().and_then(|v| v.get("code").cloned())
            .is_some_and(|v| v == 401 || v == "401")
    }

    pub fn renew(&self, vars: &Vars, net: &Net, stop: &http::Stop) -> Result<String, String> {
        let request = Roundtrip::build(&self.login, vars)?;
        let response = http::exchange(&request, net, stop)?.response;
        if !(200..300).contains(&response.status) || response.body.len() > crate::response::HANDLED {
            return Err(format!("自动登录失败 (HTTP {})", response.status));
        }
        let body: Value = serde_json::from_slice(&response.body).map_err(|_| "登录响应不是 JSON")?;
        let path = if self.path.is_empty() { "$.data.access_token" } else { &self.path };
        model::lookup(&body, path).and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty() && s.len() <= 65536 && !s.contains(['\r', '\n']))
            .map(str::to_owned).ok_or_else(|| format!("登录响应没有有效令牌 {path}"))
    }
}

#[derive(Default)]
pub struct Hooks {
    pub before: Vec<String>,
    pub after: Vec<String>,
}

#[derive(Default)]
pub struct Effects {
    pub changes: Vars,
    pub log: String,
}

#[derive(Deserialize)]
struct Output {
    headers: Vec<Pair>,
    params: Vec<Pair>,
    changes: Vars,
    logs: Vec<String>,
}

impl Effects {
    pub fn run(&mut self, scripts: &[String], e: &mut Endpoint, vars: &mut Vars, response: Option<&Response>) -> Result<(), String> {
        if scripts.is_empty() { return Ok(()) }
        let phase = if response.is_some() { "后置脚本" } else { "前置脚本" };
        if response.is_some_and(|r| r.body.len() > 4 * 1024 * 1024) {
            return Err("后置脚本仅支持 4 MiB 以内的响应".into());
        }
        let input = json!({
            "scripts": scripts, "vars": vars,
            "request": {"method": e.method, "url": e.url, "headers": e.headers, "params": e.params},
            "response": response.map(|r| json!({"status": r.status, "headers": r.headers, "body": String::from_utf8_lossy(&r.body)}))
        }).to_string();
        let out = evaluate(input).map_err(|err| format!("{phase}: {err}"))?;
        if out.changes.iter().any(|(key, value)| !model::is_name(key) || value.len() > 65536) {
            return Err(format!("{phase}: 变量名无效或值过长"));
        }
        if response.is_none() {
            e.headers = out.headers;
            e.params = out.params;
        }
        for (key, value) in out.changes {
            vars.insert(key.clone(), value.clone());
            self.changes.insert(key, value);
        }
        for line in out.logs {
            if self.log.len() >= 16384 { break }
            self.log.push_str(&format!("{phase} · {}\n", line.chars().take(1024).collect::<String>()));
        }
        Ok(())
    }
}

fn evaluate(input: String) -> Result<Output, String> {
    use rquickjs::{CatchResultExt, Context, Runtime, function::Func};
    let runtime = Runtime::new().map_err(|e| e.to_string())?;
    runtime.set_memory_limit(32 * 1024 * 1024);
    runtime.set_max_stack_size(256 * 1024);
    let deadline = Instant::now() + Duration::from_secs(1);
    runtime.set_interrupt_handler(Some(Box::new(move || Instant::now() >= deadline)));
    let context = Context::full(&runtime).map_err(|e| e.to_string())?;
    context.with(|ctx| {
        ctx.globals().set("input", input).map_err(|e| e.to_string())?;
        ctx.globals().set("uuid", Func::from(|| crate::funcs::call("uuid.v4").unwrap_or_default())).map_err(|e| e.to_string())?;
        let text = ctx.eval::<String, _>(include_str!("hooks.js")).catch(&ctx).map_err(|err| {
            if Instant::now() >= deadline { "执行超时".to_string() } else { err.to_string() }
        })?;
        serde_json::from_str(&text).map_err(|e| e.to_string())
    })
}
