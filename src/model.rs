//! 接口、环境和断言，以及它们的 TOML 文件格式。

use crate::http::Response;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Protocol {
    #[default]
    Http,
    Graphql,
    Ws,
}

impl Protocol {
    pub const ALL: [Protocol; 3] = [Self::Http, Self::Graphql, Self::Ws];

    pub fn label(self) -> &'static str {
        match self {
            Self::Http => "HTTP",
            Self::Graphql => "GraphQL",
            Self::Ws => "WebSocket",
        }
    }

    /// 连接会一直保持，而不是一问一答。
    pub fn is_live(self) -> bool {
        self == Self::Ws
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Pair {
    #[serde(default = "yes")]
    pub on: bool,
    pub name: String,
    #[serde(default)]
    pub value: String,
}

fn yes() -> bool {
    true
}

impl Pair {
    pub fn new(name: impl Into<String>, value: impl Into<String>) -> Self {
        Self { on: true, name: name.into(), value: value.into() }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AuthKind {
    #[default]
    None,
    Bearer,
    Basic,
    Key,
}

impl AuthKind {
    pub const ALL: [AuthKind; 4] = [Self::None, Self::Bearer, Self::Basic, Self::Key];
}

/// `name` 是用户名或请求头名称，`secret` 是令牌、密码或密钥。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Auth {
    pub kind: AuthKind,
    pub name: String,
    pub secret: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Op {
    #[default]
    Eq,
    Ne,
    Lt,
    Gt,
    Contains,
    Exists,
}

impl Op {
    pub const ALL: [Op; 6] = [Self::Eq, Self::Ne, Self::Lt, Self::Gt, Self::Contains, Self::Exists];

    pub fn label(self) -> &'static str {
        ["=", "≠", "<", ">", "包含", "存在"][self as usize]
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Assert {
    pub source: String,
    #[serde(default)]
    pub op: Op,
    #[serde(default)]
    pub expect: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Checked {
    pub ok: bool,
    /// `None` 表示取不到这个值。
    pub got: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Endpoint {
    pub folder: String,
    pub name: String,
    pub order: i64,
    pub protocol: Protocol,
    pub method: String,
    pub url: String,
    pub params: Vec<Pair>,
    pub headers: Vec<Pair>,
    pub auth: Auth,
    pub body: String,
    pub variables: String,
    pub asserts: Vec<Assert>,
}

impl Endpoint {
    /// 标签上显示的方法名。
    pub fn badge(&self) -> &str {
        match self.protocol {
            Protocol::Http => &self.method,
            Protocol::Graphql => "GQL",
            Protocol::Ws => "WS",
        }
    }
}

// ---- 变量 ----

pub type Vars = BTreeMap<String, String>;

/// 替换 `{{名称}}`；没有定义的原样保留。
pub fn substitute(text: &str, vars: &Vars) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("{{") {
        let Some(len) = rest[start + 2..].find("}}") else { break };
        let end = start + 2 + len + 2;
        out.push_str(&rest[..start]);
        match vars.get(rest[start + 2..end - 2].trim()) {
            Some(value) => out.push_str(value),
            None => out.push_str(&rest[start..end]),
        }
        rest = &rest[end..];
    }
    out + rest
}

/// 替换以后还剩下的第一个变量名。
pub fn missing<'a>(text: &'a str, vars: &Vars) -> Option<&'a str> {
    let mut rest = text;
    while let Some(start) = rest.find("{{") {
        let len = rest[start + 2..].find("}}")?;
        let name = rest[start + 2..start + 2 + len].trim();
        let valid = !name.is_empty() && name.chars().all(|c| c.is_alphanumeric() || "_-.".contains(c));
        if valid && !vars.contains_key(name) {
            return Some(name);
        }
        rest = &rest[start + 2 + len + 2..];
    }
    None
}

pub fn is_secret(name: &str) -> bool {
    let name = name.to_lowercase();
    ["token", "password", "secret", "key"].iter().any(|word| name.contains(word))
}

// ---- 断言 ----

pub fn check(assert: &Assert, response: &Response, body: Option<&Value>, vars: &Vars) -> Checked {
    let source = assert.source.trim();
    let got = if source == "status" {
        Some(response.status.to_string())
    } else if source == "time" {
        Some(format!("{:.0}", response.total().as_secs_f64() * 1000.))
    } else if let Some(name) = source.strip_prefix("header:") {
        response.header(name.trim()).map(str::to_string)
    } else if source == "body" {
        Some(String::from_utf8_lossy(&response.body).into_owned())
    } else {
        body.and_then(|b| lookup(b, source)).map(plain)
    };
    let expect = substitute(&assert.expect, vars);
    let number = |ok: fn(f64, f64) -> bool| match (got.as_ref().and_then(|g| g.parse().ok()), expect.trim().parse().ok()) {
        (Some(a), Some(b)) => ok(a, b),
        _ => false,
    };
    let ok = match assert.op {
        Op::Eq => got.as_deref() == Some(&expect),
        Op::Ne => got.as_ref().is_some_and(|g| *g != expect),
        Op::Lt => number(|a, b| a < b),
        Op::Gt => number(|a, b| a > b),
        Op::Contains => got.as_ref().is_some_and(|g| g.contains(&expect)),
        Op::Exists => got.is_some(),
    };
    Checked { ok, got }
}

/// 字符串去掉引号，其余按 JSON 显示。
pub fn plain(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

/// 取 `$.data[0].id` 这样的路径。
pub fn lookup<'a>(value: &'a Value, path: &str) -> Option<&'a Value> {
    let path = path.strip_prefix('$')?;
    path.split(['.', '[', ']']).filter(|p| !p.is_empty()).try_fold(value, |value, part| match value {
        Value::Array(items) => items.get(part.parse::<usize>().ok()?),
        Value::Object(map) => map.get(part.trim_matches(['"', '\''])),
        _ => None,
    })
}

// ---- 文件格式 ----

#[derive(Default, Deserialize)]
#[serde(rename_all = "lowercase")]
enum FileProtocol {
    #[default]
    Http,
    Graphql,
    Ws,
    /// 旧文件里单独的一种协议，读进来就是 HTTP。
    Sse,
}

#[derive(Deserialize)]
struct File {
    name: String,
    #[serde(default)]
    order: i64,
    #[serde(default)]
    protocol: FileProtocol,
    #[serde(default)]
    method: String,
    url: String,
    #[serde(default)]
    params: Vec<Pair>,
    #[serde(default)]
    headers: Vec<Pair>,
    #[serde(default)]
    auth: FileAuth,
    #[serde(default)]
    body: FileBody,
    #[serde(default)]
    assert: Vec<Assert>,
}

#[derive(Default, Deserialize)]
struct FileAuth {
    #[serde(default, rename = "type")]
    kind: AuthKind,
    #[serde(default)]
    name: String,
    #[serde(default)]
    secret: String,
    #[serde(default)]
    in_keychain: bool,
}

#[derive(Default, Deserialize)]
struct FileBody {
    #[serde(default)]
    text: String,
    #[serde(default)]
    variables: String,
}

fn quote(text: &str) -> String {
    toml::Value::String(text.into()).to_string()
}

/// 正文优先用不转义的多行写法，Git 里的差异才看得清。
fn block(text: &str) -> String {
    let safe = !text.contains("'''") && !text.ends_with('\'') && text.chars().all(|c| c == '\n' || c == '\t' || !c.is_control());
    if safe { format!("'''\n{text}'''") } else { quote(text) }
}

/// 直接写死的密钥不该进文件；引用变量的可以。
pub fn is_literal_secret(secret: &str) -> bool {
    !secret.is_empty() && !(secret.starts_with("{{") && secret.ends_with("}}"))
}

pub fn to_toml(e: &Endpoint) -> String {
    let mut out = format!("name = {}\norder = {}\nprotocol = \"{}\"\n", quote(&e.name), e.order, format!("{:?}", e.protocol).to_lowercase());
    if e.protocol == Protocol::Http {
        out += &format!("method = {}\n", quote(&e.method));
    }
    out += &format!("url = {}\n", quote(&e.url));
    for (key, rows) in [("params", &e.params), ("headers", &e.headers)] {
        if !rows.is_empty() {
            out += &format!("\n{key} = [\n");
            for row in rows {
                out += &format!("  {{ on = {}, name = {}, value = {} }},\n", row.on, quote(&row.name), quote(&row.value));
            }
            out += "]\n";
        }
    }
    if e.auth.kind != AuthKind::None {
        out += &format!("\n[auth]\ntype = \"{}\"\n", format!("{:?}", e.auth.kind).to_lowercase());
        if e.auth.kind != AuthKind::Bearer {
            out += &format!("name = {}\n", quote(&e.auth.name));
        }
        out += &if is_literal_secret(&e.auth.secret) { "in_keychain = true\n".to_string() } else { format!("secret = {}\n", quote(&e.auth.secret)) };
    }
    if !e.body.is_empty() || !e.variables.is_empty() {
        out += &format!("\n[body]\ntext = {}\n", block(&e.body));
        if !e.variables.is_empty() {
            out += &format!("variables = {}\n", block(&e.variables));
        }
    }
    for a in &e.asserts {
        out += &format!("\n[[assert]]\nsource = {}\nop = \"{}\"\n", quote(&a.source), format!("{:?}", a.op).to_lowercase());
        if a.op != Op::Exists {
            out += &format!("expect = {}\n", quote(&a.expect));
        }
    }
    out
}

/// `keychain` 在文件标明密钥另存时才会被调用。
pub fn from_toml(folder: &str, text: &str, keychain: impl FnOnce() -> Option<String>) -> Result<Endpoint, String> {
    let file: File = toml::from_str(text).map_err(|e| e.message().to_string())?;
    let secret = if file.auth.in_keychain { keychain().unwrap_or_default() } else { file.auth.secret };
    let mut headers = file.headers;
    let protocol = match file.protocol {
        FileProtocol::Http => Protocol::Http,
        FileProtocol::Graphql => Protocol::Graphql,
        FileProtocol::Ws => Protocol::Ws,
        FileProtocol::Sse => {
            // 以前这个请求头是自动带上的
            if !headers.iter().any(|h| h.on && h.name.eq_ignore_ascii_case("accept")) {
                headers.push(Pair::new("Accept", "text/event-stream"));
            }
            Protocol::Http
        }
    };
    Ok(Endpoint {
        folder: folder.into(),
        name: file.name,
        order: file.order,
        protocol,
        method: if file.method.is_empty() { "GET".into() } else { file.method },
        url: file.url,
        params: file.params,
        headers,
        auth: Auth { kind: file.auth.kind, name: file.auth.name, secret },
        body: file.body.text,
        variables: file.body.variables,
        asserts: file.assert,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::time::Duration;

    #[test]
    fn toml_round_trip() {
        for body in ["{\n  \"a\": \"茶\"\n}", "", "it'''s\n", "结尾'", "a\r\nb\u{1}", "\n\n开头空行"] {
            let e = Endpoint {
                folder: "订单".into(),
                name: "创建 \"订单\"".into(),
                order: 3,
                method: "POST".into(),
                url: "{{base}}/x".into(),
                params: vec![Pair { on: false, name: "a".into(), value: "1\\2".into() }],
                headers: vec![Pair::new("X", "y")],
                auth: Auth { kind: AuthKind::Basic, name: "u".into(), secret: "{{password}}".into() },
                body: body.into(),
                variables: "{}".into(),
                asserts: vec![Assert { source: "$.id".into(), op: Op::Exists, expect: String::new() }, Assert { source: "status".into(), op: Op::Ne, expect: "500".into() }],
                ..Default::default()
            };
            assert_eq!(from_toml("订单", &to_toml(&e), || None).unwrap(), e);
        }
    }

    #[test]
    fn literal_secrets_stay_out_of_the_file() {
        let mut e = Endpoint { name: "x".into(), method: "GET".into(), ..Default::default() };
        e.auth = Auth { kind: AuthKind::Bearer, name: String::new(), secret: "sk-live-1".into() };
        let text = to_toml(&e);
        assert!(!text.contains("sk-live-1"));
        assert_eq!(from_toml("", &text, || Some("sk-live-1".into())).unwrap(), e);
    }

    #[test]
    fn variables() {
        let vars = Vars::from([("base".into(), "http://a".into())]);
        assert_eq!(substitute("{{ base }}/{{no}}/{{", &vars), "http://a/{{no}}/{{");
        assert_eq!(missing("{{base}} {{no}}", &vars), Some("no"));
        // JSON 里相邻的大括号不是变量
        assert_eq!(missing("{\"a\":{\"b\":{{\"c\":1}}}}", &vars), None);
    }

    #[test]
    fn asserts() {
        let r = Response { status: 200, reason: String::new(), headers: vec![("Content-Type".into(), "application/json".into())], body: vec![], timing: vec![(crate::http::Phase::Wait, Duration::from_millis(80))] };
        let body = json!({"data": [{"id": "a", "n": 9}], "none": null});
        let run = |source: &str, op, expect: &str| check(&Assert { source: source.into(), op, expect: expect.into() }, &r, Some(&body), &Vars::new()).ok;
        assert!(run("status", Op::Eq, "200") && run("time", Op::Lt, "100") && run("header:content-type", Op::Contains, "json"));
        assert!(run("$.data[0].id", Op::Eq, "a") && run("$.data[0].n", Op::Lt, "10") && run("$.none", Op::Exists, ""));
        // 取不到的值不能算“不等于”
        assert!(!run("$.missing", Op::Ne, "x") && !run("$.missing", Op::Exists, "") && !run("$.data[0].id", Op::Gt, "1"));
    }
}
