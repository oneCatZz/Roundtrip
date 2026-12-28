//! 接口、环境和断言，以及它们的 TOML 文件格式。

use crate::{funcs, http::Response};
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::borrow::Cow;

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

/// 请求体的类型，决定怎么编辑、怎么发送和默认的 Content-Type。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BodyKind {
    Multipart,
    Form,
    Json,
    Xml,
    /// 原样发送，不自动带 Content-Type。
    #[default]
    Text,
    File,
    None,
}

impl BodyKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Multipart => "表单 multipart",
            Self::Form => "表单 urlencoded",
            Self::Json => "JSON",
            Self::Xml => "XML",
            Self::Text => "其他文本",
            Self::File => "单个文件",
            Self::None => "无请求体",
        }
    }

    /// 没有自己写 Content-Type 时用的值；文件要看扩展名。
    pub fn mime(self) -> Option<&'static str> {
        match self {
            Self::Multipart => Some("multipart/form-data"),
            Self::Form => Some("application/x-www-form-urlencoded"),
            Self::Json => Some("application/json"),
            Self::Xml => Some("application/xml"),
            Self::Text | Self::File | Self::None => None,
        }
    }

    pub fn is_form(self) -> bool {
        matches!(self, Self::Multipart | Self::Form)
    }
}

/// 表单里的一项；是文件时 `value` 是路径。
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct Field {
    #[serde(default = "yes")]
    pub on: bool,
    pub name: String,
    #[serde(default)]
    pub value: String,
    #[serde(default)]
    pub file: bool,
    /// 这一项自己的 Content-Type，空表示自动。
    #[serde(default)]
    pub mime: String,
}

impl From<Pair> for Field {
    fn from(pair: Pair) -> Self {
        Self { on: pair.on, name: pair.name, value: pair.value, ..Default::default() }
    }
}

/// 按扩展名猜文件的 Content-Type。
pub fn mime_of(path: &str) -> &'static str {
    match path.rsplit('.').next().unwrap_or_default().to_ascii_lowercase().as_str() {
        "json" => "application/json",
        "xml" => "application/xml",
        "txt" | "log" => "text/plain",
        "md" => "text/markdown",
        "csv" => "text/csv",
        "html" | "htm" => "text/html",
        "pdf" => "application/pdf",
        "zip" => "application/zip",
        "doc" => "application/msword",
        "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        "xls" => "application/vnd.ms-excel",
        "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        "ppt" => "application/vnd.ms-powerpoint",
        "pptx" => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "bmp" => "image/bmp",
        "svg" => "image/svg+xml",
        "mp3" => "audio/mpeg",
        "wav" => "audio/wav",
        "mp4" => "video/mp4",
        _ => "application/octet-stream",
    }
}

pub fn is_type(header: &str) -> bool {
    header.trim().eq_ignore_ascii_case("content-type")
}

/// Content-Type 去掉 charset 之类的参数。
pub fn essence(value: &str) -> String {
    value.split(';').next().unwrap_or_default().trim().to_ascii_lowercase()
}

pub fn is_json(mime: &str) -> bool {
    mime.ends_with("/json") || mime.ends_with("+json")
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AuthKind {
    /// 用所在分组的；分组也没有设置就不带。
    #[default]
    Inherit,
    None,
    Bearer,
    Basic,
    Key,
    OAuth2,
}

impl AuthKind {
    pub const ALL: [AuthKind; 6] = [Self::Inherit, Self::None, Self::Bearer, Self::Basic, Self::Key, Self::OAuth2];

    pub fn label(self) -> &'static str {
        ["跟随分组", "无", "Bearer Token", "Basic", "API Key", "OAuth 2.0"][self as usize]
    }
}

/// 用哪种方式换令牌。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Grant {
    /// 客户端凭证，不用登录。
    #[default]
    Client,
    /// 授权码，在浏览器里登录，带 PKCE。
    Code,
}

/// OAuth 2.0 的设置；客户端编号和密钥放在 Auth 的 name 和 secret 里。
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(default)]
pub struct OAuth {
    pub grant: Grant,
    pub token_url: String,
    pub auth_url: String,
    pub scope: String,
    /// 登录以后浏览器跳回本机的哪个端口。
    pub port: u16,
    /// 客户端编号和密钥放在请求头里，不放在请求体里。
    pub basic: bool,
}

impl Default for OAuth {
    fn default() -> Self {
        Self { grant: Grant::Client, token_url: String::new(), auth_url: String::new(), scope: String::new(), port: 17899, basic: false }
    }
}

/// 一个分组的公共设置，里面的请求都会用到。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Group {
    /// 接在以 / 开头的地址前面。
    pub base: String,
    pub headers: Vec<Pair>,
    pub auth: Auth,
    pub oauth: OAuth,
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
    Le,
    Gt,
    Ge,
    Contains,
    Excludes,
    /// 正则表达式。
    Matches,
    Type,
    /// 数组有几项、对象有几个字段或者文字有几个字；期望值可以写 >0 这样的比较。
    Length,
    Exists,
    Absent,
}

impl Op {
    pub const ALL: [Op; 13] = [
        Self::Eq,
        Self::Ne,
        Self::Lt,
        Self::Le,
        Self::Gt,
        Self::Ge,
        Self::Contains,
        Self::Excludes,
        Self::Matches,
        Self::Type,
        Self::Length,
        Self::Exists,
        Self::Absent,
    ];

    pub fn label(self) -> &'static str {
        ["=", "≠", "<", "≤", ">", "≥", "包含", "不包含", "匹配正则", "类型", "长度", "存在", "不存在"][self as usize]
    }

    /// 要不要填期望值。
    pub fn expects(self) -> bool {
        !matches!(self, Self::Exists | Self::Absent)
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

/// 收到响应后，把取到的值存进当前环境的变量；取值的写法和断言一样。
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Extract {
    pub name: String,
    pub source: String,
}

/// `value` 为空表示取不到，变量保持原样。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Extracted {
    pub rule: Extract,
    pub value: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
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
    pub oauth: OAuth,
    pub kind: BodyKind,
    pub body: String,
    pub form: Vec<Field>,
    /// 整个请求体就是这个文件。
    pub file: String,
    pub variables: String,
    pub asserts: Vec<Assert>,
    pub extracts: Vec<Extract>,
    /// 不跟随重定向。
    pub stay: bool,
    /// 这个请求自己的超时，单位是秒，0 表示一直等；空表示用设置里的。
    pub timeout: Option<u64>,
    /// 写给人看的说明，不会发送。
    pub note: String,
    pub before: String,
    pub after: String,
}

/// 这些方法一般不带请求体。
pub fn bodyless(method: &str) -> bool {
    matches!(method, "GET" | "HEAD" | "OPTIONS")
}

impl Endpoint {
    /// 补上分组的公共设置，从最近的分组排到最外层。请求自己写了的不变；请求头停用的那一行也算写了，分组的就不带。
    pub fn inherit(&mut self, groups: &[&Group]) {
        for group in groups {
            let base = group.base.trim();
            if self.url.trim_start().starts_with('/') && !base.is_empty() {
                self.url = format!("{}{}", base.trim_end_matches('/'), self.url.trim_start());
            }
            let own = self.headers.len();
            for header in group.headers.iter().filter(|h| !h.name.trim().is_empty()) {
                if !self.headers[..own].iter().any(|h| h.name.trim().eq_ignore_ascii_case(header.name.trim())) {
                    self.headers.push(header.clone());
                }
            }
            if self.auth.kind == AuthKind::Inherit && group.auth.kind != AuthKind::Inherit {
                (self.auth, self.oauth) = (group.auth.clone(), group.oauth.clone());
            }
        }
    }

    /// 要不要发送请求体：GET 这类方法只有填了内容才发。
    pub fn takes_body(&self) -> bool {
        !bodyless(&self.method)
            || match self.kind {
                BodyKind::None => false,
                BodyKind::File => !self.file.is_empty(),
                BodyKind::Multipart | BodyKind::Form => self.form.iter().any(|f| !f.name.is_empty() || !f.value.is_empty()),
                BodyKind::Json | BodyKind::Xml | BodyKind::Text => !self.body.is_empty(),
            }
    }

    /// 正在用的 Content-Type，不含参数。
    pub fn content_type(&self) -> Option<String> {
        self.headers.iter().find(|h| h.on && is_type(&h.name)).map(|h| essence(&h.value))
    }

    /// 旧文件和导入的内容没有写明请求体类型，按 Content-Type 判断。
    pub fn infer_body(&mut self) {
        if self.protocol != Protocol::Http || self.kind != BodyKind::Text {
            return;
        }
        let Some(mime) = self.content_type() else { return };
        if is_json(&mime) {
            self.kind = BodyKind::Json;
        } else if mime.ends_with("/xml") || mime.ends_with("+xml") {
            self.kind = BodyKind::Xml;
        } else if Some(mime.as_str()) == BodyKind::Form.mime()
            && let Some(form) = crate::import::form_fields(&self.body)
        {
            (self.kind, self.form) = (BodyKind::Form, form);
            self.body.clear();
        }
    }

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

/// 保持添加的顺序。
pub type Vars = IndexMap<String, String>;

/// 替换 `{{名称}}`；没有定义的原样保留。
pub fn substitute(text: &str, vars: &Vars) -> String {
    fill(text, |name| vars.get(name).cloned())
}

/// 发送时用：变量以外，内置函数也换成算出来的值，每一处各算一次。
pub fn expand(text: &str, vars: &Vars) -> String {
    fill(text, |inner| vars.get(inner).cloned().or_else(|| funcs::eval(&funcs::parse(inner)?, vars)))
}

fn fill(text: &str, value: impl Fn(&str) -> Option<String>) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("{{") {
        let Some(len) = rest[start + 2..].find("}}") else { break };
        let end = start + 2 + len + 2;
        out.push_str(&rest[..start]);
        match value(rest[start + 2..end - 2].trim()) {
            Some(value) => out.push_str(&value),
            None => out.push_str(&rest[start..end]),
        }
        rest = &rest[end..];
    }
    out + rest
}

/// 每一处双大括号里面的内容。
fn inners(text: &str) -> impl Iterator<Item = &str> {
    let mut rest = text;
    std::iter::from_fn(move || {
        let start = rest.find("{{")? + 2;
        let len = rest[start..].find("}}")?;
        let inner = rest[start..start + len].trim();
        rest = &rest[start + len + 2..];
        Some(inner)
    })
}

/// 一处引用里用到的名字，包括函数的参数。
pub fn names(inner: &str) -> Vec<&str> {
    let mut out = vec![];
    if let Some(expr) = funcs::parse(inner) {
        funcs::names(&expr, &mut out);
    }
    out
}

/// 替换以后还剩下的第一个变量名。
pub fn missing<'a>(text: &'a str, vars: &Vars) -> Option<&'a str> {
    inners(text).flat_map(names).find(|name| !vars.contains_key(*name) && !funcs::exists(name))
}

/// 这段文字为什么不能发送：缺变量，或者函数写错了。
pub fn problem(text: &str, vars: &Vars) -> Option<String> {
    if let Some(name) = missing(text, vars) {
        return Some(format!("变量 {{{{{name}}}}} 在当前环境里没有值"));
    }
    let wrong = |inner: &&str| match funcs::parse(inner) {
        Some(expr @ funcs::Expr::Call(..)) => funcs::eval(&expr, vars).is_none(),
        Some(_) => false,
        // 括号或引号没有配对，看着又像是函数
        None => funcs::LIST.iter().any(|(name, ..)| inner.strip_prefix(name).is_some_and(|rest| rest.trim_start().starts_with('('))),
    };
    inners(text).find(wrong).map(|inner| format!("函数 {inner} 的写法不对"))
}

/// 有没有引用这个变量。
pub fn mentions(text: &str, name: &str) -> bool {
    inners(text).any(|inner| names(inner).contains(&name))
}

/// 双大括号里面是变量名，或者带参数的函数。
pub fn is_ref(inner: &str) -> bool {
    is_name(inner) || matches!(funcs::parse(inner), Some(funcs::Expr::Call(..)))
}

pub fn is_name(name: &str) -> bool {
    !name.is_empty() && name.chars().all(|c| c.is_alphanumeric() || "_-.".contains(c))
}

pub fn is_secret(name: &str) -> bool {
    let name = name.to_lowercase();
    ["token", "password", "secret", "key"].iter().any(|word| name.contains(word))
}

// ---- 带注释的 JSON ----

/// 开头如果是 `{{变量}}`，返回它的长度。
fn variable(text: &str) -> Option<usize> {
    let rest = text.strip_prefix("{{")?;
    let end = rest.find("}}")?;
    is_ref(rest[..end].trim()).then_some(end + 4)
}

fn is_comment(piece: &str) -> bool {
    piece.starts_with("//") || piece.starts_with("/*")
}

/// 切成小段：字符串、`{{变量}}`、注释、空白、标点和其他字面量。不检查语法。
fn pieces(text: &str) -> Vec<&str> {
    let mut out = vec![];
    let mut rest = text;
    while let Some(first) = rest.chars().next() {
        let len = if first == '"' {
            let mut escaped = false;
            let end = rest.char_indices().skip(1).find(|(_, c)| {
                let end = *c == '"' && !escaped;
                escaped = *c == '\\' && !escaped;
                end
            });
            end.map(|(at, _)| at + 1)
        } else if rest.starts_with("//") {
            rest.find(['\r', '\n'])
        } else if rest.starts_with("/*") {
            rest[2..].find("*/").map(|at| at + 4)
        } else if let Some(len) = variable(rest) {
            Some(len)
        } else if first.is_whitespace() {
            rest.find(|c: char| !c.is_whitespace())
        } else if "{}[]:,".contains(first) {
            Some(1)
        } else {
            let skip = first.len_utf8();
            rest[skip..].find(|c: char| c.is_whitespace() || "{}[]:,\"/".contains(c)).map(|at| at + skip)
        };
        let (piece, tail) = rest.split_at(len.unwrap_or(rest.len()));
        out.push(piece);
        rest = tail;
    }
    out
}

/// 后面第一段内容是不是收尾括号，也就是前面的逗号多余。
fn closes(rest: &[&str]) -> bool {
    rest.iter().find(|p| !is_comment(p) && !p.trim().is_empty()).is_some_and(|p| matches!(*p, "}" | "]"))
}

/// 去掉注释和多余的逗号；换行都留着，报错的行号才对得上原文。
fn bare(list: &[&str]) -> String {
    let mut out = String::new();
    for (ix, piece) in list.iter().enumerate() {
        if is_comment(piece) {
            out.push(' ');
            out.extend(piece.matches('\n'));
        } else if *piece != "," || !closes(&list[ix + 1..]) {
            out.push_str(piece);
        }
    }
    out
}

/// 不加引号的 `{{变量}}` 当成一个值；不是 JSON 就返回出错的行。
fn check_json(text: &str) -> Result<(), usize> {
    let plain: String = pieces(text).into_iter().map(|p| if variable(p).is_some() { "0" } else { p }).collect();
    serde_json::from_str::<serde::de::IgnoredAny>(&plain).map(|_| ()).map_err(|e| e.line().max(1))
}

/// JSON 写错的位置（字节）、所在的行和原因。
pub struct Fault {
    pub range: std::ops::Range<usize>,
    pub line: usize,
    pub reason: &'static str,
}

/// 按发送时的样子检查 JSON，返回第一处错误。注释和 `{{变量}}` 不算错，没有内容也不算。
pub fn json_fault(text: &str) -> Option<Fault> {
    if text.trim().is_empty() {
        return None;
    }
    let list = pieces(text);
    let commented = list.iter().any(|p| is_comment(p));
    // 每一段在检查用的文本和原文里的起点，用来把出错位置换算回原文
    let (mut plain, mut starts, mut from) = (String::new(), vec![], 0);
    for (ix, &piece) in list.iter().enumerate() {
        starts.push((plain.len(), from));
        from += piece.len();
        if is_comment(piece) {
            plain.push(' ');
            plain.extend(piece.matches('\n'));
        } else if variable(piece).is_some() {
            plain.push('0');
        } else if piece != "," || !commented || !closes(&list[ix + 1..]) {
            // 有注释时发送会顺带去掉多余的逗号，没有注释就原样发出
            plain.push_str(piece);
        }
    }
    let error = serde_json::from_str::<serde::de::IgnoredAny>(&plain).err()?;
    let message = error.to_string();
    let has = |part: &str| message.contains(part);
    let ended = has("EOF");
    let mut at = if ended {
        text.len()
    } else {
        let above: usize = plain.split_inclusive('\n').take(error.line().saturating_sub(1)).map(str::len).sum();
        let hit = above + error.column().saturating_sub(1);
        let ix = starts.partition_point(|(start, _)| *start <= hit).max(1) - 1;
        starts[ix].1 + (hit - starts[ix].0).min(list[ix].len() - 1)
    };
    while !text.is_char_boundary(at) {
        at -= 1;
    }
    // 落在空白或结尾上时，标出前面最近的一个字
    if text[at..].chars().next().is_none_or(char::is_whitespace) {
        at = text[..at].trim_end().char_indices().next_back().map_or(0, |(i, _)| i);
    }
    let rest = &text[at..];
    let first = rest.chars().next()?;
    let reason = if ended {
        "没有写完，少了收尾的括号或引号"
    } else if "，：；“”‘’｛｝【】".contains(first) {
        "这里是中文标点，要换成英文的"
    } else if matches!(first, '}' | ']') && text[..at].trim_end().ends_with(',') {
        "括号前面多了一个逗号"
    } else if has("key must be") {
        "名称要用双引号括起来"
    } else if has("expected `:`") {
        "名称后面少了冒号"
    } else if has("expected `,`") {
        "前面少了逗号，或者括号没有配对"
    } else if has("expected value") || has("expected ident") {
        "这里要填一个值，文字要用双引号括起来"
    } else if has("control character") {
        "字符串少了结尾的引号，或者里面有换行"
    } else if has("escape") || has("unicode") {
        "反斜杠后面的写法不对"
    } else if has("number") {
        "数字的写法不对"
    } else if has("trailing characters") {
        "前面已经是完整的 JSON，这里多了内容"
    } else {
        "这里不是有效的 JSON"
    };
    let word = rest.find(|c: char| !c.is_alphanumeric()).unwrap_or(rest.len());
    Some(Fault { range: at..at + word.max(first.len_utf8()), line: text[..at].matches('\n').count() + 1, reason })
}

/// 带注释的 JSON 去掉注释后的样子。没有注释，或者去掉以后也不是 JSON，返回 None，内容照原样用。
pub fn without_comments(text: &str) -> Option<String> {
    let list = pieces(text);
    if !list.iter().any(|p| is_comment(p)) {
        return None;
    }
    let text = bare(&list);
    check_json(&text).is_ok().then_some(text)
}

/// 重排缩进，保留注释、`{{变量}}` 和数字原来的写法；不是 JSON 就返回出错的行。
pub fn pretty_json(text: &str) -> Result<String, usize> {
    let list = pieces(text);
    check_json(&bare(&list))?;
    let commented = list.iter().any(|p| is_comment(p));
    let (mut out, mut depth) = (String::new(), 0usize);
    // due：下一段要另起一行；fresh：原文里这一段在新的一行；empty：括号刚打开
    let (mut due, mut fresh, mut empty) = (false, false, false);
    for (ix, &piece) in list.iter().enumerate() {
        if piece.trim().is_empty() {
            fresh |= piece.contains('\n');
            continue;
        }
        // 有注释时留着多余的逗号，取消注释后还能直接用
        if piece == "," && !commented && closes(&list[ix + 1..]) {
            continue;
        }
        let comment = is_comment(piece);
        if matches!(piece, "}" | "]") {
            depth = depth.saturating_sub(1);
            due = !empty;
        } else if comment && fresh && !out.is_empty() {
            due = true;
        }
        // 写在行尾的注释跟着那一行走
        if due && (!comment || fresh) {
            out.push('\n');
            out.push_str(&"  ".repeat(depth));
        } else if !out.is_empty() && !matches!(piece, "," | ":" | "}" | "]") {
            out.push(' ');
        }
        out.push_str(piece);
        empty = matches!(piece, "{" | "[");
        if empty {
            depth += 1;
        }
        due = empty || piece == "," || comment && (due || fresh || piece.starts_with("//"));
        fresh = false;
    }
    Ok(out)
}

// ---- 断言 ----

/// 按“取值”的写法从响应里取一个值。
fn pick<'a>(source: &str, response: &'a Response, body: Option<&'a Value>) -> Option<Cow<'a, str>> {
    let source = source.trim();
    if source == "status" {
        Some(response.status.to_string().into())
    } else if source == "time" {
        Some(format!("{:.0}", response.total().as_secs_f64() * 1000.).into())
    } else if let Some(name) = source.strip_prefix("header:") {
        response.header(name.trim()).map(Cow::Borrowed)
    } else if source == "body" {
        Some(String::from_utf8_lossy(&response.body))
    } else {
        body.and_then(|b| lookup(b, source)).map(|v| plain(v).into())
    }
}

pub fn extract(rule: Extract, response: &Response, body: Option<&Value>) -> Extracted {
    // 写着 null 的等于没有；太长的多半是写错了路径，不当变量存
    let null = body.and_then(|b| lookup(b, rule.source.trim())).is_some_and(Value::is_null);
    let value = pick(&rule.source, response, body).filter(|v| !null && v.len() <= 64 * 1024).map(Cow::into_owned);
    Extracted { rule, value }
}

pub fn check(assert: &Assert, response: &Response, body: Option<&Value>, vars: &Vars) -> Checked {
    let source = assert.source.trim();
    let mut got = pick(source, response, body);
    let expect = substitute(&assert.expect, vars);
    // 类型和长度要看 JSON 里的值，不是 JSON 路径的都是文字
    let value = source.starts_with('$').then(|| body.and_then(|b| lookup(b, source))).flatten();
    match assert.op {
        Op::Type => {
            got = got.map(|_| match value {
                Some(value) => type_name(value).into(),
                None if matches!(source, "status" | "time") => "number".into(),
                None => "string".into(),
            })
        }
        Op::Length => {
            got = got.and_then(|text| match value {
                Some(Value::Array(list)) => Some(list.len()),
                Some(Value::Object(map)) => Some(map.len()),
                Some(Value::String(_)) | None => Some(text.chars().count()),
                Some(_) => None,
            }
            .map(|n| n.to_string().into()))
        }
        _ => {}
    }
    let compare = |expect: &str, ok: fn(f64, f64) -> bool| match (got.as_ref().and_then(|g| g.trim().parse().ok()), expect.trim().parse().ok()) {
        (Some(a), Some(b)) => ok(a, b),
        _ => false,
    };
    let ok = match assert.op {
        Op::Eq => got.as_deref() == Some(expect.as_str()),
        Op::Ne => got.as_ref().is_some_and(|g| *g != expect),
        Op::Lt => compare(&expect, |a, b| a < b),
        Op::Le => compare(&expect, |a, b| a <= b),
        Op::Gt => compare(&expect, |a, b| a > b),
        Op::Ge => compare(&expect, |a, b| a >= b),
        Op::Contains => got.as_ref().is_some_and(|g| g.contains(&expect)),
        Op::Excludes => got.as_ref().is_some_and(|g| !g.contains(&expect)),
        Op::Matches => regex::Regex::new(&expect).is_ok_and(|r| got.as_ref().is_some_and(|g| r.is_match(g))),
        Op::Type => got.as_deref().is_some_and(|g| g.eq_ignore_ascii_case(expect.trim())),
        Op::Length => {
            let expect = expect.trim();
            if let Some(n) = expect.strip_prefix(">=") {
                compare(n, |a, b| a >= b)
            } else if let Some(n) = expect.strip_prefix("<=") {
                compare(n, |a, b| a <= b)
            } else if let Some(n) = expect.strip_prefix('>') {
                compare(n, |a, b| a > b)
            } else if let Some(n) = expect.strip_prefix('<') {
                compare(n, |a, b| a < b)
            } else {
                compare(expect, |a, b| a == b)
            }
        }
        Op::Exists => got.is_some(),
        Op::Absent => got.is_none(),
    };
    // 结果只用来展示，不跟着存一份完整的响应体
    let got = got.map(|g| if g.len() > 4096 { g.chars().take(1000).collect() } else { g.into_owned() });
    Checked { ok, got }
}

fn type_name(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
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

/// 排好版的 JSON 里，光标所在的那个值的路径；停在一行的空白处就取这一行的第一个值。
/// 名称里有点或方括号的写不成路径，返回空。
pub fn path_at(text: &str, offset: usize) -> Option<String> {
    /// 一层括号：对象正在等哪个名称的值，数组到了第几项。
    struct Level {
        path: Option<String>,
        array: Option<usize>,
        key: Option<(usize, String)>,
    }
    let mut levels: Vec<Level> = vec![];
    let mut spots: Vec<(std::ops::Range<usize>, Option<String>)> = vec![];
    let mut from = 0;
    for piece in pieces(text) {
        let start = from;
        from += piece.len();
        if piece.trim().is_empty() || is_comment(piece) || piece == ":" {
            continue;
        }
        if matches!(piece, "}" | "]") {
            levels.pop();
            continue;
        }
        if piece == "," {
            if let Some(level) = levels.last_mut() {
                level.key = None;
                level.array = level.array.map(|n| n + 1);
            }
            continue;
        }
        let (begin, path) = match levels.last_mut() {
            None => (start, Some("$".to_string())),
            Some(Level { path, array: Some(n), .. }) => (start, path.as_ref().map(|p| format!("{p}[{n}]"))),
            Some(level) => match &level.key {
                None => {
                    level.key = Some((start, serde_json::from_str(piece).ok()?));
                    continue;
                }
                Some((begin, key)) => {
                    let plain = !key.is_empty() && !key.contains(['.', '[', ']']) && key.trim_matches(['"', '\'']) == key;
                    (*begin, level.path.as_ref().filter(|_| plain).map(|p| format!("{p}.{key}")))
                }
            },
        };
        spots.push((begin..from, path.clone()));
        if matches!(piece, "{" | "[") {
            levels.push(Level { path, array: (piece == "[").then_some(0), key: None });
        }
    }
    let hit = spots.iter().position(|(range, _)| range.start <= offset && offset <= range.end);
    let hit = hit.or_else(|| {
        let begin = text.get(..offset)?.rfind('\n').map_or(0, |i| i + 1);
        let end = text.get(offset..)?.find('\n').map_or(text.len(), |i| i + offset);
        spots.iter().position(|(range, _)| (begin..end).contains(&range.start))
    })?;
    spots.swap_remove(hit).1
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
    #[serde(default)]
    extract: Vec<Extract>,
    #[serde(default = "yes")]
    follow: bool,
    #[serde(default)]
    timeout: Option<u64>,
    #[serde(default)]
    note: String,
    #[serde(default)]
    before: String,
    #[serde(default)]
    after: String,
}

/// 分组文件夹里的公共设置。
#[derive(Deserialize)]
struct FileGroup {
    #[serde(default)]
    base: String,
    #[serde(default)]
    headers: Vec<Pair>,
    #[serde(default)]
    auth: FileAuth,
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
    #[serde(flatten)]
    oauth: OAuth,
}

impl FileAuth {
    /// 标明另存的密钥从钥匙串里取。
    fn open(self, keychain: impl FnOnce() -> Option<String>) -> (Auth, OAuth) {
        let secret = if self.in_keychain { keychain().unwrap_or_default() } else { self.secret };
        (Auth { kind: self.kind, name: self.name, secret }, self.oauth)
    }
}

#[derive(Default, Deserialize)]
struct FileBody {
    #[serde(default, rename = "type")]
    kind: Option<BodyKind>,
    #[serde(default)]
    fields: Vec<Field>,
    #[serde(default)]
    file: String,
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

fn rows_toml(key: &str, rows: &[Pair]) -> String {
    if rows.is_empty() {
        return String::new();
    }
    let lines: String = rows.iter().map(|row| format!("  {{ on = {}, name = {}, value = {} }},\n", row.on, quote(&row.name), quote(&row.value))).collect();
    format!("\n{key} = [\n{lines}]\n")
}

/// 跟随分组的不用写。
fn auth_toml(auth: &Auth, oauth: &OAuth) -> String {
    if auth.kind == AuthKind::Inherit {
        return String::new();
    }
    let mut out = format!("\n[auth]\ntype = \"{}\"\n", format!("{:?}", auth.kind).to_lowercase());
    if auth.kind == AuthKind::None {
        return out;
    }
    if auth.kind != AuthKind::Bearer {
        out += &format!("name = {}\n", quote(&auth.name));
    }
    out += &if is_literal_secret(&auth.secret) { "in_keychain = true\n".to_string() } else { format!("secret = {}\n", quote(&auth.secret)) };
    if auth.kind == AuthKind::OAuth2 {
        out += &format!("grant = \"{}\"\ntoken_url = {}\nscope = {}\nbasic = {}\n", format!("{:?}", oauth.grant).to_lowercase(), quote(&oauth.token_url), quote(&oauth.scope), oauth.basic);
        if oauth.grant == Grant::Code {
            out += &format!("auth_url = {}\nport = {}\n", quote(&oauth.auth_url), oauth.port);
        }
    }
    out
}

pub fn group_toml(group: &Group) -> String {
    format!("base = {}\n", quote(&group.base)) + &rows_toml("headers", &group.headers) + &auth_toml(&group.auth, &group.oauth)
}

pub fn group_from_toml(text: &str, keychain: impl FnOnce() -> Option<String>) -> Result<Group, String> {
    let file: FileGroup = toml::from_str(text).map_err(|e| e.message().to_string())?;
    let (auth, oauth) = file.auth.open(keychain);
    Ok(Group { base: file.base, headers: file.headers, auth, oauth })
}

pub fn to_toml(e: &Endpoint) -> String {
    let mut out = format!("name = {}\norder = {}\nprotocol = \"{}\"\n", quote(&e.name), e.order, format!("{:?}", e.protocol).to_lowercase());
    if e.protocol == Protocol::Http {
        out += &format!("method = {}\n", quote(&e.method));
    }
    out += &format!("url = {}\n", quote(&e.url));
    if e.stay {
        out += "follow = false\n";
    }
    if let Some(seconds) = e.timeout {
        out += &format!("timeout = {seconds}\n");
    }
    for (key, text) in [("before", &e.before), ("after", &e.after)] {
        if !text.is_empty() {
            out += &format!("{key} = {}\n", block(text));
        }
    }
    if !e.note.is_empty() {
        out += &format!("note = {}\n", block(&e.note));
    }
    out += &rows_toml("params", &e.params);
    out += &rows_toml("headers", &e.headers);
    out += &auth_toml(&e.auth, &e.oauth);
    let typed = e.protocol == Protocol::Http && !matches!(e.kind, BodyKind::Text | BodyKind::None);
    if typed || !e.body.is_empty() || !e.variables.is_empty() || !e.form.is_empty() || !e.file.is_empty() {
        out += "\n[body]\n";
        if e.protocol == Protocol::Http {
            out += &format!("type = \"{}\"\n", format!("{:?}", e.kind).to_lowercase());
        }
        if !e.body.is_empty() {
            out += &format!("text = {}\n", block(&e.body));
        }
        if !e.variables.is_empty() {
            out += &format!("variables = {}\n", block(&e.variables));
        }
        if !e.file.is_empty() {
            out += &format!("file = {}\n", quote(&e.file));
        }
        if !e.form.is_empty() {
            out += "fields = [\n";
            for f in &e.form {
                let file = if f.file { ", file = true" } else { "" };
                let mime = if f.mime.is_empty() { String::new() } else { format!(", mime = {}", quote(&f.mime)) };
                out += &format!("  {{ on = {}, name = {}, value = {}{file}{mime} }},\n", f.on, quote(&f.name), quote(&f.value));
            }
            out += "]\n";
        }
    }
    for a in &e.asserts {
        out += &format!("\n[[assert]]\nsource = {}\nop = \"{}\"\n", quote(&a.source), format!("{:?}", a.op).to_lowercase());
        if a.op.expects() {
            out += &format!("expect = {}\n", quote(&a.expect));
        }
    }
    for x in &e.extracts {
        out += &format!("\n[[extract]]\nname = {}\nsource = {}\n", quote(&x.name), quote(&x.source));
    }
    out
}

/// `keychain` 在文件标明密钥另存时才会被调用。
pub fn from_toml(folder: &str, text: &str, keychain: impl FnOnce() -> Option<String>) -> Result<Endpoint, String> {
    let file: File = toml::from_str(text).map_err(|e| e.message().to_string())?;
    let (auth, oauth) = file.auth.open(keychain);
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
    let mut endpoint = Endpoint {
        folder: folder.into(),
        name: file.name,
        order: file.order,
        protocol,
        method: if file.method.is_empty() { "GET".into() } else { file.method },
        url: file.url,
        params: file.params,
        headers,
        auth,
        oauth,
        kind: file.body.kind.unwrap_or_default(),
        body: file.body.text,
        form: file.body.fields,
        file: file.body.file,
        variables: file.body.variables,
        asserts: file.assert,
        extracts: file.extract,
        stay: !file.follow,
        timeout: file.timeout,
        note: file.note,
        before: file.before,
        after: file.after,
    };
    if file.body.kind.is_none() {
        endpoint.infer_body();
    }
    Ok(endpoint)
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
        let r = Response { status: 200, reason: String::new(), headers: vec![("Content-Type".into(), "application/json".into())], body: Default::default(), timing: vec![(crate::http::Phase::Wait, Duration::from_millis(80))] };
        let body = json!({"data": [{"id": "a", "n": 9}], "none": null});
        let run = |source: &str, op, expect: &str| check(&Assert { source: source.into(), op, expect: expect.into() }, &r, Some(&body), &Vars::new()).ok;
        assert!(run("status", Op::Eq, "200") && run("time", Op::Lt, "100") && run("header:content-type", Op::Contains, "json"));
        assert!(run("$.data[0].id", Op::Eq, "a") && run("$.data[0].n", Op::Lt, "10") && run("$.none", Op::Exists, ""));
        // 取不到的值不能算“不等于”
        assert!(!run("$.missing", Op::Ne, "x") && !run("$.missing", Op::Exists, "") && !run("$.data[0].id", Op::Gt, "1"));
    }

    #[test]
    fn functions_in_text() {
        let vars = Vars::from([("id".into(), "abc".into())]);
        assert_eq!(expand("x={{ md5(id) }}&y={{nope}}", &vars), "x=900150983cd24fb0d6963f7d28e17f72&y={{nope}}");
        assert_eq!(missing("{{md5(id, upper(no))}}", &vars), Some("no"));
        assert!(problem("{{md5(id, no)}}", &vars).unwrap().contains("{{no}}"));
        for wrong in ["{{md5(id}}", "{{hmac.sha1(id)}}", "{{nope(id)}}"] {
            assert!(problem(wrong, &vars).unwrap().contains("写法不对"), "{wrong}");
        }
        assert_eq!(problem("{{md5(id)}} {\"a\":{\"b\":{{\"c\":1}}}}", &vars), None);
        assert!(mentions("{{sha1(a, md5(token))}}", "token") && !mentions("{{sha1('token')}}", "token"));
    }

    #[test]
    fn more_asserts() {
        let r = Response { status: 200, reason: String::new(), headers: vec![], body: Default::default(), timing: vec![] };
        let body = json!({"list": [1, 2, 3], "name": "茶 abc", "n": 5, "null": null, "o": {"a": 1}, "on": true});
        let run = |source: &str, op, expect: &str| check(&Assert { source: source.into(), op, expect: expect.into() }, &r, Some(&body), &Vars::new()).ok;
        for (source, op, good, bad) in [
            ("$.n", Op::Le, "5", "4"),
            ("$.n", Op::Ge, "5", "6"),
            ("$.name", Op::Excludes, "x", "abc"),
            ("$.name", Op::Matches, r"^茶 \w{3}$", r"^\d+$"),
            ("$.name", Op::Matches, "abc", "("),
            ("$.list", Op::Type, "array", "object"),
            ("$.null", Op::Type, "null", "string"),
            ("$.on", Op::Type, "Boolean", "number"),
            ("status", Op::Type, "number", "string"),
            ("$.list", Op::Length, "3", "2"),
            ("$.list", Op::Length, ">=3", ">3"),
            ("$.list", Op::Length, "<4", "<=2"),
            ("$.o", Op::Length, "1", "0"),
            ("$.name", Op::Length, "5", "7"),
        ] {
            assert!(run(source, op, good), "{source} {op:?} {good}");
            assert!(!run(source, op, bad), "{source} {op:?} {bad}");
        }
        assert!(run("$.none", Op::Absent, "") && !run("$.null", Op::Absent, ""));
        // 取不到的值，除了“不存在”都不能算通过
        for op in Op::ALL.into_iter().filter(|op| *op != Op::Absent) {
            assert!(!run("$.none", op, ""), "{op:?}");
        }
    }

    #[test]
    fn json_paths_from_a_position() {
        let value = json!({"data": [{"id": "a"}, {"id": "b", "tags": ["x", "y"]}], "a.b": 1, "n": 2});
        let text = serde_json::to_string_pretty(&value).unwrap();
        let at = |needle: &str| path_at(&text, text.find(needle).unwrap() + 1);
        for (needle, path) in [("\"b\",", "$.data[1].id"), ("\"y\"", "$.data[1].tags[1]"), ("\"tags\"", "$.data[1].tags"), ("\"n\"", "$.n")] {
            assert_eq!(at(needle).as_deref(), Some(path), "{needle}");
            assert!(lookup(&value, path).is_some());
        }
        assert_eq!(at("\"a.b\""), None, "写不成路径的不能给出错的");
        // 停在一行开头的空白里，取这一行的值
        assert_eq!(path_at(&text, text.find("  \"n\"").unwrap()).as_deref(), Some("$.n"));
    }

    #[test]
    fn oauth_and_notes_round_trip() {
        let mut e = Endpoint { name: "x".into(), method: "GET".into(), note: "# 说明\n用 \"引号\"\n".into(), ..Default::default() };
        e.auth = Auth { kind: AuthKind::OAuth2, name: "app".into(), secret: "{{secret}}".into() };
        e.oauth = OAuth { grant: Grant::Code, token_url: "{{base}}/token".into(), auth_url: "https://a/login".into(), scope: "a b".into(), port: 1234, basic: true };
        assert_eq!(from_toml("", &to_toml(&e), || None).unwrap(), e);
        let group = Group { base: "http://a".into(), headers: vec![Pair::new("X", "1")], auth: e.auth.clone(), oauth: e.oauth.clone() };
        assert_eq!(group_from_toml(&group_toml(&group), || None).unwrap(), group);
        e.auth.secret = "sk-live-1".into();
        assert!(!to_toml(&e).contains("sk-live-1") && !group_toml(&Group { auth: e.auth, ..group }).contains("sk-live-1"));
        // 明确写了“无”，和没有写不一样
        let none = Endpoint { auth: Auth { kind: AuthKind::None, ..Default::default() }, ..Default::default() };
        assert_eq!(from_toml("", &to_toml(&none), || None).unwrap().auth.kind, AuthKind::None);
        assert_eq!(from_toml("", &to_toml(&Endpoint::default()), || None).unwrap().auth.kind, AuthKind::Inherit);
    }
}
