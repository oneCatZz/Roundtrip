//! OAuth 2.0：换令牌、刷新，以及在浏览器里登录。令牌存在系统钥匙串里，不进集合文件。

use crate::{
    app::{Roundtrip, encode_form},
    funcs,
    http::{self, Request, Stop},
    model::{self, AuthKind, Endpoint, Grant, OAuth, Vars},
    net::{Net, TIMEOUT},
    secrets::Secrets,
};
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::HashMap,
    io::{ErrorKind, Read as _, Write as _},
    net::{TcpListener, TcpStream},
    path::Path,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant},
};

/// 离到期还有这么多秒就提前换，免得路上过期。
const EARLY: i64 = 30;
/// 在浏览器里登录最多等这么久。
const PATIENCE: Duration = Duration::from_secs(300);

#[derive(Clone, Serialize, Deserialize)]
pub struct Token {
    pub access: String,
    kind: String,
    refresh: Option<String>,
    /// 到期的 Unix 时间，服务端没说就为空。
    pub expires: Option<i64>,
}

impl Token {
    pub fn fresh(&self) -> bool {
        self.expires.is_none_or(|at| at - EARLY > chrono::Utc::now().timestamp())
    }

    /// 能不能不用登录就换新的。
    pub fn renewable(&self) -> bool {
        self.refresh.is_some()
    }

    /// Authorization 请求头的内容。
    pub fn header(&self) -> String {
        let kind = if self.kind.is_empty() || self.kind.eq_ignore_ascii_case("bearer") { "Bearer" } else { &self.kind };
        format!("{kind} {}", self.access)
    }
}

#[derive(Default)]
struct Shelf {
    secrets: Secrets,
    /// 查过钥匙串的都记着，没有的也记，界面每次重绘都会来问。
    known: HashMap<String, Option<Token>>,
}

/// 存令牌的地方，界面和后台请求共用一份。
#[derive(Default)]
pub struct Vault {
    shelf: Mutex<Shelf>,
    /// 同时只换一个令牌，后来的等着用前面换好的。
    gate: Mutex<()>,
}

pub type Shared = Arc<Vault>;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Vault {
    /// 测试用：只放在内存里，不写进系统钥匙串。
    #[cfg(test)]
    pub fn memory() -> Shared {
        let vault = Self::default();
        lock(&vault.shelf).secrets.failed = true;
        Arc::new(vault)
    }

    fn get(&self, key: &str) -> Option<Token> {
        let mut shelf = lock(&self.shelf);
        if let Some(known) = shelf.known.get(key) {
            return known.clone();
        }
        let token = shelf.secrets.get(key).and_then(|text| serde_json::from_str(&text).ok());
        shelf.known.insert(key.into(), token.clone());
        token
    }

    fn set(&self, key: &str, token: Option<Token>) {
        let text = token.as_ref().and_then(|t| serde_json::to_string(t).ok()).unwrap_or_default();
        let mut shelf = lock(&self.shelf);
        shelf.secrets.set(key, &text);
        shelf.known.insert(key.into(), token);
    }
}

/// 换令牌要用的全部内容，变量已经替换好。
#[derive(Clone)]
pub struct Plan {
    key: String,
    id: String,
    secret: String,
    config: OAuth,
    vault: Shared,
}

impl Plan {
    /// 不用 OAuth 2.0 的返回空。endpoint 要先补上分组的设置。
    pub fn new(root: &Path, endpoint: &Endpoint, vars: &Vars, vault: &Shared) -> Result<Option<Self>, String> {
        if endpoint.auth.kind != AuthKind::OAuth2 {
            return Ok(None);
        }
        let fill = |text: &str| model::problem(text, vars).map_or_else(|| Ok(model::expand(text.trim(), vars)), Err);
        let config = OAuth { token_url: fill(&endpoint.oauth.token_url)?, auth_url: fill(&endpoint.oauth.auth_url)?, scope: fill(&endpoint.oauth.scope)?, ..endpoint.oauth.clone() };
        let (id, secret) = (fill(&endpoint.auth.name)?, fill(&endpoint.auth.secret)?);
        if config.token_url.is_empty() {
            return Err("OAuth 2.0 还没有填令牌地址".into());
        }
        if id.is_empty() {
            return Err("OAuth 2.0 还没有填客户端 ID".into());
        }
        let key = format!("{}|oauth|{:?}|{}|{id}|{}", root.display(), config.grant, config.token_url, config.scope);
        Ok(Some(Self { key, id, secret, config, vault: vault.clone() }))
    }

    /// 存着的令牌，可能已经过期。
    pub fn saved(&self) -> Option<Token> {
        self.vault.get(&self.key)
    }

    pub fn forget(&self) {
        self.vault.set(&self.key, None);
    }

    /// 能用的令牌：没过期就用存着的，过期了刷新，客户端凭证直接换新的。
    /// stale 是刚被服务端拒绝的那个，不能再用。
    pub fn token(&self, net: &Net, stop: &Stop, stale: Option<&str>) -> Result<Token, String> {
        let _turn = lock(&self.vault.gate);
        let saved = self.saved();
        if let Some(token) = saved.as_ref().filter(|t| t.fresh() && stale != Some(t.access.as_str())) {
            return Ok(token.clone());
        }
        if let Some(refresh) = saved.and_then(|t| t.refresh) {
            match self.ask(net, stop, &[("grant_type", "refresh_token"), ("refresh_token", &refresh)]) {
                Ok(token) => {
                    // 没有给新的刷新令牌，原来的接着用
                    let token = Token { refresh: token.refresh.or(Some(refresh)), ..token };
                    self.vault.set(&self.key, Some(token.clone()));
                    return Ok(token);
                }
                Err(error) if self.config.grant == Grant::Code => return Err(format!("刷新令牌失败：{error}")),
                Err(_) => stop.check()?,
            }
        }
        if self.config.grant == Grant::Code {
            return Err("还没有可用的令牌，先在“鉴权”里点“获取令牌”".into());
        }
        let token = self.ask(net, stop, &[("grant_type", "client_credentials"), ("scope", &self.config.scope)])?;
        self.vault.set(&self.key, Some(token.clone()));
        Ok(token)
    }

    /// 向令牌地址要一个令牌；空的参数不发。
    fn ask(&self, net: &Net, stop: &Stop, fields: &[(&str, &str)]) -> Result<Token, String> {
        let mut fields = fields.to_vec();
        let mut headers = vec![("Accept".to_string(), "application/json".to_string()), ("Content-Type".into(), "application/x-www-form-urlencoded".into())];
        if self.config.basic && !self.secret.is_empty() {
            let pair = format!("{}:{}", encode_form(&self.id), encode_form(&self.secret));
            headers.push(("Authorization".into(), format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(pair))));
        } else {
            fields.extend([("client_id", self.id.as_str()), ("client_secret", self.secret.as_str())]);
        }
        let body: Vec<String> = fields.iter().filter(|(_, value)| !value.is_empty()).map(|(name, value)| format!("{name}={}", encode_form(value))).collect();
        let request = Request { method: "POST".into(), url: self.config.token_url.clone(), headers, body: body.join("&").into() };
        // 不带项目的 Cookie，也不跟着重定向把密钥发到别处；一直等的设置在这里不合适
        let net = Net { tls: net.tls.clone(), timeout: net.timeout.or(Some(TIMEOUT)), follow: false, route: net.route.clone(), jar: None };
        let response = http::exchange(&request, &net, stop).map_err(|e| format!("换令牌时出错：{e}"))?.response;
        let reply: Value = serde_json::from_slice(&response.body).unwrap_or_default();
        let text = |name: &str| reply[name].as_str().filter(|s| !s.is_empty()).map(str::to_string);
        let ok = (200..300).contains(&response.status);
        let Some(access) = text("access_token").filter(|_| ok) else {
            let why = text("error_description").or_else(|| text("error")).unwrap_or_else(|| format!("HTTP {}", response.status));
            return Err(format!("服务端没有给令牌：{why}"));
        };
        let seconds = reply["expires_in"].as_i64().or_else(|| reply["expires_in"].as_str()?.parse().ok());
        Ok(Token { access, kind: text("token_type").unwrap_or_default(), refresh: text("refresh_token"), expires: seconds.map(|s| chrono::Utc::now().timestamp().saturating_add(s)) })
    }
}

/// 登录以后浏览器跳回的地址，要在服务端登记。
pub fn callback(port: u16) -> String {
    format!("http://127.0.0.1:{port}/callback")
}

/// 正在浏览器里进行的一次登录。
pub struct Login {
    plan: Plan,
    listener: TcpListener,
    state: String,
    verifier: String,
    /// 要在浏览器里打开的地址。
    pub url: String,
}

impl Login {
    /// 先在本机等着，再打开浏览器。
    pub fn start(plan: Plan) -> Result<Self, String> {
        let config = &plan.config;
        let mut url = url::Url::parse(&config.auth_url).ok().filter(|u| matches!(u.scheme(), "http" | "https")).ok_or("授权地址要以 http:// 或 https:// 开头")?;
        let listener = TcpListener::bind(("127.0.0.1", config.port)).map_err(|_| format!("端口 {} 被占用，换一个回调端口", config.port))?;
        listener.set_nonblocking(true).map_err(|e| e.to_string())?;
        let (state, verifier) = (funcs::token(), funcs::token());
        {
            let mut query = url.query_pairs_mut();
            query.append_pair("response_type", "code").append_pair("client_id", &plan.id).append_pair("redirect_uri", &callback(config.port)).append_pair("state", &state);
            query.append_pair("code_challenge", &funcs::challenge(&verifier)).append_pair("code_challenge_method", "S256");
            if !config.scope.is_empty() {
                query.append_pair("scope", &config.scope);
            }
        }
        Ok(Self { listener, state, verifier, url: url.into(), plan })
    }

    /// 等浏览器跳回来，再用授权码换令牌。
    pub fn finish(self, net: &Net, stop: &Stop) -> Result<(), String> {
        let since = Instant::now();
        let code = loop {
            stop.check()?;
            if since.elapsed() > PATIENCE {
                return Err("等了 5 分钟还没有登录，已停止".into());
            }
            match self.listener.accept() {
                Ok((stream, _)) => {
                    if let Some(answer) = self.answer(stream) {
                        break answer?;
                    }
                }
                Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::Interrupted | ErrorKind::ConnectionAborted) => std::thread::sleep(Duration::from_millis(100)),
                Err(e) => return Err(e.to_string()),
            }
        };
        let Plan { key, config, vault, .. } = &self.plan;
        let _turn = lock(&vault.gate);
        let token = self.plan.ask(net, stop, &[("grant_type", "authorization_code"), ("code", &code), ("redirect_uri", &callback(config.port)), ("code_verifier", &self.verifier)])?;
        vault.set(key, Some(token));
        Ok(())
    }

    /// 回答浏览器的一次访问；不是这次登录跳回来的就返回空，接着等。
    fn answer(&self, mut stream: TcpStream) -> Option<Result<String, String>> {
        stream.set_nonblocking(false).ok()?;
        stream.set_read_timeout(Some(Duration::from_secs(2))).ok()?;
        stream.set_write_timeout(Some(Duration::from_secs(2))).ok()?;
        let (mut data, mut chunk) = (vec![], [0u8; 4096]);
        while !data.windows(4).any(|w| w == b"\r\n\r\n") && data.len() < 32 * 1024 {
            match stream.read(&mut chunk) {
                Ok(n) if n > 0 => data.extend_from_slice(&chunk[..n]),
                _ => break,
            }
        }
        let head = String::from_utf8_lossy(&data).into_owned();
        let path = head.strip_prefix("GET ").and_then(|rest| rest.split_whitespace().next()).unwrap_or_default();
        let url = url::Url::parse(&format!("http://127.0.0.1{path}")).ok()?;
        let query: HashMap<String, String> = url.query_pairs().into_owned().collect();
        let mut reply = |status: &str, text: &str| {
            let page = format!("<!doctype html><meta charset=\"utf-8\"><title>Roundtrip</title><p style=\"font:16px system-ui;margin:20vh auto;text-align:center\">{text}</p>");
            write!(stream, "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{page}", page.len()).ok();
        };
        // 对不上 state 的可能是别的网页伪造的
        if url.path() != "/callback" || query.get("state") != Some(&self.state) {
            reply("404 Not Found", "Not found");
            return None;
        }
        if let Some(code) = query.get("code") {
            reply("200 OK", "已经登录，可以回到 Roundtrip 了。<br>Signed in. You can go back to Roundtrip.");
            return Some(Ok(code.clone()));
        }
        reply("200 OK", "登录没有成功，请回到 Roundtrip 查看原因。<br>Sign-in failed. See Roundtrip for details.");
        let why = query.get("error_description").or(query.get("error")).cloned().unwrap_or_default();
        Some(Err(format!("登录没有成功：{why}")))
    }
}

impl Roundtrip {
    /// 换令牌的办法；不用 OAuth 2.0 的返回空。
    pub fn plan(&self, endpoint: &Endpoint, vars: &Vars) -> Result<Option<Plan>, String> {
        Plan::new(&self.ws.root, endpoint, vars, &self.vault)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::demo::script;

    fn plan(url: &str, change: impl FnOnce(&mut Endpoint)) -> Plan {
        let mut e = Endpoint::default();
        e.auth = model::Auth { kind: AuthKind::OAuth2, name: "app".into(), secret: "{{key}}".into() };
        e.oauth.token_url = format!("{url}/token");
        e.oauth.scope = "read write".into();
        change(&mut e);
        Plan::new(Path::new("/test"), &e, &Vars::from([("key".into(), "a&b".into())]), &Vault::memory()).unwrap().unwrap()
    }

    fn net() -> Net {
        Net::from(http::tls_config())
    }

    fn token(access: &str, refresh: &str, seconds: i64) -> (u16, String) {
        (200, serde_json::json!({ "access_token": access, "refresh_token": refresh, "expires_in": seconds, "token_type": "bearer" }).to_string())
    }

    /// 请求体里的表单。
    fn form(request: &str) -> HashMap<String, String> {
        url::form_urlencoded::parse(request.split("\r\n\r\n").nth(1).unwrap().as_bytes()).into_owned().collect()
    }

    #[test]
    fn client_credentials() {
        let (url, seen) = script(vec![token("one", "", 3600), (200, "{\"access_token\":\"two\",\"expires_in\":\"3600\"}".into())]);
        let plan = plan(&url, |_| {});
        let (net, stop) = (net(), Stop::default());
        assert_eq!(plan.token(&net, &stop, None).unwrap().header(), "Bearer one");
        assert_eq!(plan.token(&net, &stop, None).unwrap().access, "one", "没过期就接着用");
        let sent = form(&seen.recv().unwrap());
        assert_eq!((sent["grant_type"].as_str(), sent["scope"].as_str(), sent["client_id"].as_str(), sent["client_secret"].as_str()), ("client_credentials", "read write", "app", "a&b"));
        assert_eq!(plan.token(&net, &stop, Some("one")).unwrap().access, "two", "被拒绝的不能再用");
        assert!(plan.saved().unwrap().expires.is_some(), "有的服务端把秒数写成文字");
        plan.forget();
        assert!(plan.saved().is_none());
    }

    #[test]
    fn credentials_in_the_header() {
        let (url, seen) = script(vec![token("one", "", 60)]);
        plan(&url, |e| e.oauth.basic = true).token(&net(), &Stop::default(), None).unwrap();
        let sent = seen.recv().unwrap();
        // app:a%26b
        assert!(sent.contains("Authorization: Basic YXBwOmElMjZi\r\n"), "{sent}");
        assert!(!form(&sent).contains_key("client_secret"));
    }

    #[test]
    fn expired_tokens_are_refreshed() {
        let (url, seen) = script(vec![(200, "{\"access_token\":\"two\",\"expires_in\":0}".into()), (400, "{\"error\":\"invalid_grant\"}".into())]);
        let plan = plan(&url, |e| e.oauth.grant = Grant::Code);
        let (net, stop) = (net(), Stop::default());
        assert!(plan.token(&net, &stop, None).is_err(), "授权码方式没有登录过就不能发送");
        plan.vault.set(&plan.key, Some(Token { access: "one".into(), kind: String::new(), refresh: Some("r1".into()), expires: Some(0) }));
        assert_eq!(plan.token(&net, &stop, None).unwrap().access, "two");
        let sent = form(&seen.recv().unwrap());
        assert_eq!((sent["grant_type"].as_str(), sent["refresh_token"].as_str()), ("refresh_token", "r1"));
        assert!(plan.token(&net, &stop, None).err().unwrap().contains("invalid_grant"));
        assert_eq!(form(&seen.recv().unwrap())["refresh_token"], "r1", "没有给新的刷新令牌就接着用原来的");
    }

    #[test]
    fn browser_login() {
        let (url, seen) = script(vec![token("one", "r1", 3600)]);
        let port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let plan = plan(&url, |e| {
            e.oauth.grant = Grant::Code;
            e.oauth.auth_url = "https://login.example.com/authorize?tenant=1".into();
            e.oauth.port = port;
        });
        let login = Login::start(plan.clone()).unwrap();
        assert!(Login::start(plan.clone()).err().unwrap().contains("被占用"));
        let query: HashMap<String, String> = url::Url::parse(&login.url).unwrap().query_pairs().into_owned().collect();
        assert_eq!((query["tenant"].as_str(), query["response_type"].as_str(), query["redirect_uri"].as_str()), ("1", "code", callback(port).as_str()));

        let waiting = std::thread::spawn(move || login.finish(&net(), &Stop::default()));
        let visit = |path: String| {
            let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
            write!(stream, "GET {path} HTTP/1.1\r\nHost: localhost\r\n\r\n").unwrap();
            let mut page = String::new();
            stream.read_to_string(&mut page).unwrap();
            page
        };
        assert!(visit("/callback?code=evil&state=wrong".into()).starts_with("HTTP/1.1 404"), "伪造的回调不能算数");
        assert!(visit(format!("/callback?code=c%2F1&state={}", query["state"])).starts_with("HTTP/1.1 200"));
        waiting.join().unwrap().unwrap();
        let sent = form(&seen.recv().unwrap());
        assert_eq!((sent["code"].as_str(), sent["redirect_uri"].as_str()), ("c/1", callback(port).as_str()));
        assert_eq!(funcs::challenge(&sent["code_verifier"]), query["code_challenge"]);
        assert_eq!(plan.saved().unwrap().access, "one");
    }
}
