//! 识别要导入的内容，读 cURL、Postman 集合和 OpenAPI（JSON 或 YAML），以及导出 cURL。别的工具的格式在 foreign 里。

use crate::{
    foreign,
    http::{Body, Piece},
    model::{Auth, AuthKind, BodyKind, Endpoint, Field, Grant, OAuth, Pair, Protocol},
};
use serde_json::Value;

pub fn is_curl(text: &str) -> bool {
    let text = text.trim_start();
    text.starts_with("curl ") || text.starts_with("curl.exe ")
}

pub fn parse(text: &str) -> Result<Vec<Endpoint>, String> {
    let text = text.trim();
    if text.is_empty() {
        return Err("还没有要导入的内容".into());
    }
    if is_curl(text) {
        return curl(text).map(|e| vec![e]);
    }
    if foreign::is_bru(text) {
        let list = foreign::bru(text);
        return if list.is_empty() { Err("文件能读，但里面没有接口".into()) } else { Ok(list) };
    }
    let doc: Value = match serde_json::from_str(text) {
        Ok(doc) => doc,
        Err(_) => serde_yaml_ng::from_str(text).map_err(|_| UNKNOWN)?,
    };
    let list = if doc["paths"].is_object() {
        openapi(&doc)
    } else if doc["item"].is_array() {
        postman(&doc)
    } else if doc["log"]["entries"].is_array() {
        foreign::har(&doc)
    } else if doc["resources"].is_array() || doc["type"].as_str().is_some_and(|kind| kind.starts_with("collection.insomnia.rest")) {
        foreign::insomnia(&doc)
    } else if doc["items"].is_array() {
        foreign::bruno(&doc)
    } else {
        return Err(UNKNOWN.into());
    };
    if list.is_empty() { Err("文件能读，但里面没有接口".into()) } else { Ok(list) }
}

const UNKNOWN: &str = "认不出这段内容，支持 cURL、OpenAPI、HAR，以及 Postman、Insomnia 和 Bruno 导出的内容";

/// 把地址里的查询参数拆出来。
pub fn split_query(url: &str) -> (String, Vec<Pair>) {
    let Some((base, query)) = url.split_once('?') else { return (url.into(), vec![]) };
    let query = query.split('#').next().unwrap_or_default();
    let pairs = query.split('&').filter(|p| !p.is_empty()).map(|p| {
        let (k, v) = p.split_once('=').unwrap_or((p, ""));
        Pair::new(decode(k), decode(v))
    });
    (base.into(), pairs.collect())
}

/// 拆开 `a=1&b=2` 这样的请求体；不像表单就返回 None。
pub fn form_fields(text: &str) -> Option<Vec<Field>> {
    let pair = |part: &str| {
        let (k, v) = part.split_once('=')?;
        (!k.is_empty() && !k.contains(['"', '<', '\n'])).then(|| Field::from(Pair::new(decode(k), decode(v))))
    };
    text.trim().split('&').filter(|p| !p.is_empty()).map(pair).collect()
}

fn decode(text: &str) -> String {
    percent(&text.replace('+', " "))
}

/// 还原 `%E4%B8%AD` 这样的编码；还原出来不是 UTF-8 就保留原文。
pub fn percent(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = vec![];
    let mut i = 0;
    while i < bytes.len() {
        let hex = (bytes[i] == b'%').then(|| text.get(i + 1..i + 3)).flatten().and_then(|h| u8::from_str_radix(h, 16).ok());
        match hex {
            Some(b) => {
                out.push(b);
                i += 3;
            }
            None => {
                out.push(bytes[i]);
                i += 1;
            }
        }
    }
    String::from_utf8(out).unwrap_or_else(|_| text.into())
}

pub fn pretty(text: &str) -> String {
    match serde_json::from_str::<Value>(text) {
        Ok(value) if value.is_object() || value.is_array() => serde_json::to_string_pretty(&value).unwrap_or_default(),
        _ => text.into(),
    }
}

pub fn path_name(url: &str) -> String {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    match rest.split_once('/') {
        Some((_, path)) if !path.is_empty() => format!("/{path}"),
        _ => rest.into(),
    }
}

// ---- cURL ----

fn words(text: &str) -> Vec<String> {
    let mut out = vec![];
    let mut word: Option<String> = None;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\'' => {
                // $'..' 里的转义
                let ansi = word.as_deref().is_some_and(|w| w.ends_with('$'));
                let word = word.get_or_insert_default();
                if ansi {
                    word.pop();
                }
                while let Some(c) = chars.next() {
                    match c {
                        '\'' => break,
                        '\\' if ansi => match chars.next() {
                            Some('n') => word.push('\n'),
                            Some('t') => word.push('\t'),
                            Some('r') => word.push('\r'),
                            Some('u') => {
                                let hex: String = (0..4).filter_map(|_| chars.next()).collect();
                                word.extend(u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32));
                            }
                            Some(c) => word.push(c),
                            None => break,
                        },
                        c => word.push(c),
                    }
                }
            }
            '"' => {
                let word = word.get_or_insert_default();
                while let Some(c) = chars.next() {
                    match c {
                        '"' => break,
                        '\\' => match chars.next() {
                            Some(c @ ('"' | '\\' | '$' | '`')) => word.push(c),
                            Some('\n') => {}
                            Some(c) => word.extend(['\\', c]),
                            None => break,
                        },
                        c => word.push(c),
                    }
                }
            }
            // 续行：反斜杠，或 Windows 的 ^
            '\\' | '^' if matches!(chars.peek(), Some('\n' | '\r')) => {
                if chars.next() == Some('\r') {
                    chars.next_if_eq(&'\n');
                }
            }
            '\\' => word.get_or_insert_default().extend(chars.next()),
            c if c.is_whitespace() => out.extend(word.take()),
            c => word.get_or_insert_default().push(c),
        }
    }
    out.extend(word);
    out
}

/// curl -F 的一项：`名称=值`、`名称=@路径`，后面可以跟 `;type=`。
fn curl_field(text: &str) -> Option<Field> {
    let (name, rest) = text.split_once('=')?;
    let mut field: Field = Pair::new(name, "").into();
    field.file = rest.starts_with('@');
    let rest = if field.file { &rest[1..] } else { rest };
    let options = if let Some(inner) = rest.strip_prefix('"') {
        let (mut end, mut escaped) = (inner.len(), false);
        for (at, c) in inner.char_indices() {
            if escaped {
                // 只有引号和反斜杠需要转义，Windows 路径里单独的反斜杠要留着
                if !matches!(c, '"' | '\\') {
                    field.value.push('\\');
                }
                field.value.push(c);
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '"' {
                end = at + 1;
                break;
            } else {
                field.value.push(c);
            }
        }
        &inner[end..]
    } else {
        let end = rest.find(if field.file { ";" } else { ";type=" }).unwrap_or(rest.len());
        field.value = rest[..end].into();
        &rest[end..]
    };
    if let Some(mime) = options.split(';').find_map(|o| o.trim().strip_prefix("type=")) {
        field.mime = mime.into();
    }
    Some(field)
}

fn curl(text: &str) -> Result<Endpoint, String> {
    let mut e = Endpoint { folder: "导入".into(), ..Default::default() };
    let (mut url, mut data, mut as_query) = (String::new(), Vec::<String>::new(), false);
    let mut args = words(text).into_iter().skip(1);
    while let Some(arg) = args.next() {
        // -XPOST 和 --request=POST 这样连写的
        let (flag, inline) = if let Some((flag, value)) = arg.split_once('=').filter(|_| arg.starts_with("--")) {
            (flag.to_string(), Some(value.to_string()))
        } else if arg.len() > 2 && !arg.starts_with("--") && ["-X", "-H", "-d", "-F", "-u", "-b", "-A", "-e"].contains(&arg.get(..2).unwrap_or_default()) {
            (arg[..2].to_string(), Some(arg[2..].to_string()))
        } else {
            (arg, None)
        };
        let mut value = || inline.clone().or_else(|| args.next()).unwrap_or_default();
        match flag.as_str() {
            "-X" | "--request" => e.method = value().to_uppercase(),
            "-H" | "--header" => {
                if let Some((k, v)) = value().split_once(':') {
                    e.headers.push(Pair::new(k.trim(), v.trim()));
                }
            }
            "-d" | "--data" | "--data-binary" | "--data-ascii" => {
                let value = value();
                match value.strip_prefix('@') {
                    Some(path) => e.file = path.into(),
                    None => data.push(value),
                }
            }
            "--data-raw" | "--data-urlencode" => data.push(value()),
            "--json" => {
                data.push(value());
                e.headers.push(Pair::new("Content-Type", "application/json"));
            }
            "-u" | "--user" => {
                let value = value();
                let (name, secret) = value.split_once(':').unwrap_or((&value, ""));
                e.auth = Auth { kind: AuthKind::Basic, name: name.into(), secret: secret.into() };
            }
            "-b" | "--cookie" => e.headers.push(Pair::new("Cookie", value())),
            "-A" | "--user-agent" => e.headers.push(Pair::new("User-Agent", value())),
            "-e" | "--referer" => e.headers.push(Pair::new("Referer", value())),
            "-G" | "--get" => as_query = true,
            "-I" | "--head" => e.method = "HEAD".into(),
            "--url" => url = value(),
            "-F" | "--form" => e.form.extend(curl_field(&value())),
            "--form-string" => e.form.extend(value().split_once('=').map(|(k, v)| Field::from(Pair::new(k, v)))),
            "-o" | "--output" | "-m" | "--max-time" | "--connect-timeout" | "-x" | "--proxy" | "--cacert" | "--cert" | "--key" | "-w" | "--write-out" | "--retry" => {
                value();
            }
            flag if flag.starts_with('-') => {}
            _ if url.is_empty() => url = flag,
            _ => {}
        }
    }
    if url.is_empty() {
        return Err("没有在 cURL 里找到地址".into());
    }
    if !url.contains("://") && !url.starts_with("{{") {
        url = format!("http://{url}");
    }
    let body = data.join("&");
    if as_query && !body.is_empty() {
        url += &format!("{}{body}", if url.contains('?') { '&' } else { '?' });
    } else {
        e.body = pretty(&body);
    }
    if !e.form.is_empty() {
        e.kind = BodyKind::Multipart;
    } else if !e.file.is_empty() && e.body.is_empty() {
        e.kind = BodyKind::File;
    }
    let empty = e.body.is_empty() && e.kind == BodyKind::Text;
    if e.method.is_empty() {
        e.method = if empty { "GET".into() } else { "POST".into() };
    }
    // curl 默认的表单类型要写出来，否则含义会变
    if !empty && e.kind != BodyKind::Multipart && !e.headers.iter().any(|h| h.name.eq_ignore_ascii_case("content-type")) {
        e.headers.push(Pair::new("Content-Type", "application/x-www-form-urlencoded"));
    }
    if let Some(ix) = e.headers.iter().position(|h| h.name.eq_ignore_ascii_case("authorization") && h.value.starts_with("Bearer ")) {
        let header = e.headers.remove(ix);
        e.auth = Auth { kind: AuthKind::Bearer, name: String::new(), secret: header.value[7..].trim().into() };
    }
    (e.url, e.params) = split_query(&url);
    e.name = path_name(&e.url);
    Ok(e)
}

/// 只保留服务地址、参数名和头名称。路径也可能含有 webhook 密钥。
pub fn masked_curl(mut request: crate::http::Request) -> String {
    const MASK: &str = "REDACTED";
    request.url = url::Url::parse(&request.url).ok()
        .filter(|u| matches!(u.scheme(), "http" | "https" | "ws" | "wss") && u.host_str().is_some())
        .map(|mut url| {
            let _ = url.set_username("");
            let _ = url.set_password(None);
            url.set_fragment(None);
            if url.path() != "/" { url.set_path("/REDACTED"); }
            let keys: Vec<_> = url.query_pairs().map(|(k, _)| k.into_owned()).collect();
            url.set_query(None);
            for key in keys {
                url.query_pairs_mut().append_pair(&key, MASK);
            }
            url.to_string()
        }).unwrap_or_else(|| MASK.into());
    for (_, value) in &mut request.headers {
        *value = MASK.into();
    }
    if !matches!(&request.body, Body::Text(text) if text.is_empty()) {
        request.body = Body::Text(MASK.into());
    }
    to_curl(&request)
}

/// 导出 cURL；地址、请求头和请求体都已经替换好变量。
pub fn to_curl(request: &crate::http::Request) -> String {
    let q = |s: &str| format!("'{}'", s.replace('\'', "'\\''"));
    let mut out = format!("curl -X {} {}", request.method, q(&request.url));
    let form = matches!(request.body, Body::Form { .. });
    for (k, v) in &request.headers {
        // 表单的 Content-Type 由 curl 自己带上，分隔符才对得上
        if !form || !k.eq_ignore_ascii_case("content-type") {
            out += &format!(" \\\n  -H {}", q(&format!("{k}: {v}")));
        }
    }
    match &request.body {
        Body::Text(text) if text.is_empty() => {}
        Body::Text(text) => out += &format!(" \\\n  --data-raw {}", q(text)),
        Body::File(path) => out += &format!(" \\\n  --data-binary {}", q(&format!("@{}", path.display()))),
        Body::Form { parts, .. } => {
            let quoted = |s: &str| format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""));
            for part in parts {
                let (name, mime) = (&part.name, &part.mime);
                out += &match &part.content {
                    Piece::Text(text) if mime.is_empty() => format!(" \\\n  --form-string {}", q(&format!("{name}={text}"))),
                    Piece::Text(text) => format!(" \\\n  -F {}", q(&format!("{name}={};type={mime}", quoted(text)))),
                    Piece::File(path) => format!(" \\\n  -F {}", q(&format!("{name}=@{};type={mime}", quoted(&path.display().to_string())))),
                };
            }
        }
    }
    out
}

// ---- Postman ----

pub fn text(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        other => crate::model::plain(other),
    }
}

fn postman(doc: &Value) -> Vec<Endpoint> {
    let mut out = vec![];
    let root = doc["info"]["name"].as_str().unwrap_or("Postman").to_string();
    walk(doc["item"].as_array(), &root, &doc["auth"], 0, &mut out);
    out
}

fn walk(items: Option<&Vec<Value>>, folder: &str, auth: &Value, depth: usize, out: &mut Vec<Endpoint>) {
    for item in items.into_iter().flatten() {
        let name = item["name"].as_str().unwrap_or("未命名");
        let auth = if item["auth"].is_object() { &item["auth"] } else { auth };
        if item["item"].is_array() && depth < 8 {
            walk(item["item"].as_array(), &format!("{folder}/{}", name.replace('/', "_")), auth, depth + 1, out);
            continue;
        }
        let request = &item["request"];
        if request.is_null() {
            continue;
        }
        let raw = request.as_str().or(request["url"].as_str()).or(request["url"]["raw"].as_str()).unwrap_or_default();
        let rows = |list: &Value| {
            list.as_array().into_iter().flatten().map(|h| Pair { on: h["disabled"] != true, name: text(&h["key"]), value: text(&h["value"]) }).collect::<Vec<_>>()
        };
        let (url, mut params) = split_query(raw);
        if request["url"]["query"].is_array() {
            params = rows(&request["url"]["query"]);
        }
        let mut e = Endpoint { folder: folder.into(), name: name.into(), method: request["method"].as_str().unwrap_or("GET").to_uppercase(), url, params, headers: rows(&request["header"]), note: request["description"].as_str().or(request["description"]["content"].as_str()).unwrap_or_default().into(), ..Default::default() };
        let body = &request["body"];
        match body["mode"].as_str() {
            Some("graphql") => {
                e.protocol = Protocol::Graphql;
                e.body = text(&body["graphql"]["query"]);
                e.variables = pretty(&text(&body["graphql"]["variables"]));
            }
            Some("urlencoded") => {
                e.kind = BodyKind::Form;
                e.form = rows(&body["urlencoded"]).into_iter().map(Field::from).collect();
            }
            Some("formdata") => {
                e.kind = BodyKind::Multipart;
                for (item, pair) in body["formdata"].as_array().into_iter().flatten().zip(rows(&body["formdata"])) {
                    let field = Field { file: item["type"] == "file", mime: text(&item["contentType"]), ..pair.into() };
                    // 一项可以选了好几个文件
                    match &item["src"] {
                        Value::Array(list) if field.file && !list.is_empty() => e.form.extend(list.iter().map(|src| Field { value: text(src), ..field.clone() })),
                        src if field.file => e.form.push(Field { value: text(src), ..field }),
                        _ => e.form.push(field),
                    }
                }
            }
            Some("file") => (e.kind, e.file) = (BodyKind::File, text(&body["file"]["src"])),
            _ => {
                e.body = pretty(&text(&body["raw"]));
                match body["options"]["raw"]["language"].as_str() {
                    Some("json") => e.kind = BodyKind::Json,
                    Some("xml") => e.kind = BodyKind::Xml,
                    _ => {}
                }
            }
        }
        let auth = if request["auth"].is_object() { &request["auth"] } else { auth };
        let field = |kind: &str, key: &str| match &auth[kind] {
            Value::Array(list) => list.iter().find(|x| x["key"] == key).map(|x| text(&x["value"])).unwrap_or_default(),
            other => text(&other[key]),
        };
        e.auth = match auth["type"].as_str() {
            Some("bearer") => Auth { kind: AuthKind::Bearer, name: String::new(), secret: field("bearer", "token") },
            Some("basic") => Auth { kind: AuthKind::Basic, name: field("basic", "username"), secret: field("basic", "password") },
            Some("apikey") if field("apikey", "in") != "query" => Auth { kind: AuthKind::Key, name: field("apikey", "key"), secret: field("apikey", "value") },
            Some("noauth") => Auth { kind: AuthKind::None, ..Default::default() },
            Some("oauth2") => {
                let (get, code) = (|key: &str| field("oauth2", key), field("oauth2", "grant_type").starts_with("authorization_code"));
                if get("accessTokenUrl").is_empty() {
                    // 只留下了一个现成的令牌
                    Auth { kind: AuthKind::Bearer, name: String::new(), secret: get("accessToken") }
                } else {
                    let grant = if code { Grant::Code } else { Grant::Client };
                    e.oauth = OAuth { grant, token_url: get("accessTokenUrl"), auth_url: get("authUrl"), scope: get("scope"), basic: get("client_authentication") != "body", ..Default::default() };
                    Auth { kind: AuthKind::OAuth2, name: get("clientId"), secret: get("clientSecret") }
                }
            }
            _ => Auth::default(),
        };
        out.push(e);
    }
}

// ---- OpenAPI ----

fn openapi(doc: &Value) -> Vec<Endpoint> {
    let base = doc["servers"][0]["url"].as_str().map(str::to_string).or_else(|| doc["host"].as_str().map(|h| format!("https://{h}{}", doc["basePath"].as_str().unwrap_or_default()))).unwrap_or_default();
    let base = base.trim_end_matches('/');
    let base = if base.contains("://") { base.to_string() } else { format!("{{{{base}}}}{base}") };
    let title = doc["info"]["title"].as_str().unwrap_or("OpenAPI");
    let mut out = vec![];
    for (path, item) in doc["paths"].as_object().into_iter().flatten() {
        for method in ["get", "post", "put", "patch", "delete"] {
            let op = &item[method];
            if !op.is_object() {
                continue;
            }
            let name = ["summary", "operationId"].iter().find_map(|k| op[k].as_str()).map_or_else(|| format!("{} {path}", method.to_uppercase()), str::to_string);
            let folder = match op["tags"][0].as_str() {
                Some(tag) => format!("{}/{}", title.replace('/', "_"), tag.replace('/', "_")),
                None => title.replace('/', "_"),
            };
            // {id} 变成 {{id}}，发送前就能看出缺哪个值
            let url = format!("{base}{}", path.replace('{', "{{").replace('}', "}}"));
            let mut e = Endpoint { folder, name, method: method.to_uppercase(), url, note: text(&op["description"]), ..Default::default() };
            let shared = item["parameters"].as_array().into_iter().flatten();
            for p in shared.chain(op["parameters"].as_array().into_iter().flatten()).map(|p| resolve(doc, p)) {
                let schema = resolve(doc, &p["schema"]);
                let example = [&p["example"], &schema["example"], &schema["default"], &p["default"]].into_iter().find(|v| !v.is_null()).map(text).unwrap_or_default();
                let pair = Pair { on: p["required"] == true || !example.is_empty(), name: text(&p["name"]), value: example };
                match p["in"].as_str() {
                    Some("query") => e.params.push(pair),
                    Some("header") => e.headers.push(pair),
                    Some("formData") => e.form.push(Field { file: p["type"] == "file", ..pair.into() }),
                    _ => {}
                }
            }
            if !e.form.is_empty() {
                let multipart = op["consumes"][0] == "multipart/form-data" || e.form.iter().any(|f| f.file);
                e.kind = if multipart { BodyKind::Multipart } else { BodyKind::Form };
            }
            let media = &resolve(doc, &op["requestBody"])["content"];
            let content = &media["application/json"];
            let legacy = op["parameters"].as_array().into_iter().flatten().map(|p| resolve(doc, p)).find(|p| p["in"] == "body");
            let body = if !content["example"].is_null() {
                Some(content["example"].clone())
            } else if content["schema"].is_object() {
                Some(sample(doc, &content["schema"], 0))
            } else {
                legacy.map(|p| sample(doc, &p["schema"], 0))
            };
            if let Some(body) = body {
                e.body = serde_json::to_string_pretty(&body).unwrap_or_default();
                e.kind = BodyKind::Json;
            } else if let Some(kind) = [BodyKind::Multipart, BodyKind::Form].into_iter().find(|k| media[k.mime().unwrap_or_default()].is_object()) {
                e.kind = kind;
                let schema = resolve(doc, &media[kind.mime().unwrap_or_default()]["schema"]);
                for (name, field) in schema["properties"].as_object().into_iter().flatten() {
                    let field = resolve(doc, field);
                    let file = [field, resolve(doc, &field["items"])].iter().any(|f| f["format"] == "binary" || !f["contentMediaType"].is_null());
                    let value = [&field["example"], &field["default"]].into_iter().find(|v| !v.is_null()).map(text).unwrap_or_default();
                    e.form.push(Field { file, ..Pair::new(name.as_str(), if file { String::new() } else { value }).into() });
                }
            }
            out.push(e);
        }
    }
    out
}

fn resolve<'a>(doc: &'a Value, value: &'a Value) -> &'a Value {
    let mut value = value;
    for _ in 0..8 {
        match value["$ref"].as_str().and_then(|r| r.strip_prefix('#')).and_then(|p| doc.pointer(p)) {
            Some(target) => value = target,
            None => break,
        }
    }
    value
}

/// 按结构造一个示例，方便直接改。
fn sample(doc: &Value, schema: &Value, depth: usize) -> Value {
    let schema = resolve(doc, schema);
    if depth > 6 {
        return Value::Null;
    }
    for key in ["example", "default"] {
        if !schema[key].is_null() {
            return schema[key].clone();
        }
    }
    if let Some(first) = schema["enum"].get(0) {
        return first.clone();
    }
    for key in ["allOf", "oneOf", "anyOf"] {
        if let Some(list) = schema[key].as_array() {
            if key != "allOf" {
                return list.first().map_or(Value::Null, |s| sample(doc, s, depth + 1));
            }
            let mut map = serde_json::Map::new();
            for part in list {
                if let Value::Object(o) = sample(doc, part, depth + 1) {
                    map.extend(o);
                }
            }
            return Value::Object(map);
        }
    }
    match schema["type"].as_str() {
        Some("string") => "".into(),
        Some("integer" | "number") => 0.into(),
        Some("boolean") => false.into(),
        Some("array") => Value::Array(vec![sample(doc, &schema["items"], depth + 1)]),
        _ => Value::Object(schema["properties"].as_object().into_iter().flatten().map(|(k, v)| (k.clone(), sample(doc, v, depth + 1))).collect()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn curl_commands() {
        let e = &parse("curl -X POST 'https://a.cn/v1/x?q=%E8%8C%B6&b' \\\n  -H 'X-A: 1' -H \"Authorization: Bearer t\\\"1\" \\\r\n --data-raw $'{\"a\":\"it\\'s\"}' --compressed").unwrap()[0];
        assert_eq!((e.method.as_str(), e.url.as_str(), e.name.as_str()), ("POST", "https://a.cn/v1/x", "/v1/x"));
        assert_eq!(e.params, vec![Pair::new("q", "茶"), Pair::new("b", "")]);
        assert_eq!((e.auth.kind, e.auth.secret.as_str()), (AuthKind::Bearer, "t\"1"));
        assert_eq!(e.body, "{\n  \"a\": \"it's\"\n}");
        let e = &parse("curl -XPUT -uadmin:p:w a.cn -d x=1 -d y=2").unwrap()[0];
        assert_eq!((e.method.as_str(), e.url.as_str(), e.body.as_str(), e.auth.secret.as_str()), ("PUT", "http://a.cn", "x=1&y=2", "p:w"));
        assert!(parse("curl -v").is_err());
    }

    #[test]
    fn curl_export_reimports() {
        let r = crate::http::Request { method: "POST".into(), url: "http://a/x".into(), headers: vec![("X".into(), "it's".into())], body: "b'c".into() };
        let e = &parse(&to_curl(&r)).unwrap()[0];
        assert_eq!((e.headers[0].value.as_str(), e.body.as_str()), ("it's", "b'c"));
    }

    #[test]
    fn postman_collections() {
        let doc = r#"{"info":{"name":"会员"},"auth":{"type":"bearer","bearer":[{"key":"token","value":"{{t}}"}]},"item":[{"name":"积分","item":[{"name":"增加","request":{"method":"POST","url":{"raw":"{{base}}/p?a=1","query":[{"key":"a","value":"1","disabled":true}]},"body":{"mode":"raw","raw":"{\"n\":1}"}}}]},{"name":"详情","request":"https://a.cn/m"}]}"#;
        let list = parse(doc).unwrap();
        assert_eq!((list.len(), list[0].folder.as_str(), list[1].url.as_str()), (2, "会员/积分", "https://a.cn/m"));
        assert_eq!((list[0].params[0].on, list[0].auth.secret.as_str(), list[0].url.as_str()), (false, "{{t}}", "{{base}}/p"));
    }

    #[test]
    fn openapi_documents() {
        let yaml = "openapi: 3.0.0\ninfo: {title: 门店}\nservers: [{url: 'https://a.cn/v1/'}]\npaths:\n  /s/{id}:\n    post:\n      summary: 改\n      tags: [店]\n      parameters: [{name: q, in: query, schema: {type: string, default: x}}]\n      requestBody: {content: {application/json: {schema: {$ref: '#/components/schemas/S'}}}}\ncomponents: {schemas: {S: {type: object, properties: {n: {type: integer}, s: {$ref: '#/components/schemas/S'}}}}}\n";
        let e = &parse(yaml).unwrap()[0];
        assert_eq!((e.url.as_str(), e.folder.as_str(), e.params[0].value.as_str()), ("https://a.cn/v1/s/{{id}}", "门店/店", "x"));
        assert!(e.body.contains("\"n\": 0"));
        assert!(parse("hello").is_err() && parse("{\"paths\":{}}").is_err());
    }
}
