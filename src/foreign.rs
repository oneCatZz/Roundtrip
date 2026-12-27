//! 导入别的工具导出的内容：浏览器的 HAR、Insomnia 和 Bruno。

use crate::{
    import::{form_fields, path_name, percent, pretty, split_query, text},
    model::{Auth, AuthKind, BodyKind, Endpoint, Field, Grant, OAuth, Pair, Protocol, is_name, is_secret, is_type},
};
use serde_json::{Value, json};
use std::collections::HashSet;

/// 名称和值的列表；停用的写法各家不一样。
fn rows(list: &Value) -> Vec<Pair> {
    list.as_array().into_iter().flatten().map(|row| Pair { on: row["disabled"] != true && row["enabled"] != false, name: text(&row["name"]), value: text(&row["value"]) }).collect()
}

/// 换掉分组名里的 /，免得多出一级。
fn join(folder: &str, name: &str) -> String {
    format!("{folder}/{}", name.replace('/', "_"))
}

fn is_socket(url: &str) -> bool {
    url.starts_with("ws://") || url.starts_with("wss://")
}

/// 上级的请求头，自己没有写的才加。
fn share(e: &mut Endpoint, shared: &[Pair]) {
    let own = e.headers.len();
    for header in shared {
        if !e.headers[..own].iter().any(|h| h.name.eq_ignore_ascii_case(&header.name)) {
            e.headers.push(header.clone());
        }
    }
}

fn simple(kind: AuthKind, name: String, secret: String) -> Auth {
    Auth { kind, name, secret }
}

/// API Key 可以放在请求头或者地址的参数里。
fn api_key(e: &mut Endpoint, name: String, secret: String, query: bool) {
    if query {
        e.params.push(Pair::new(name, secret));
    } else {
        e.auth = simple(AuthKind::Key, name, secret);
    }
}

/// 只支持客户端凭证和授权码两种方式，别的不带。
fn oauth(e: &mut Endpoint, grant: &str, auth: Auth, config: OAuth) {
    let grant = match grant {
        "client_credentials" => Grant::Client,
        "authorization_code" | "authorization_code_with_pkce" => Grant::Code,
        _ => return,
    };
    (e.auth, e.oauth) = (Auth { kind: AuthKind::OAuth2, ..auth }, OAuth { grant, ..config });
}

// ---- HAR ----

/// 浏览器自己会加的请求头，留着反而碍事。
fn noise(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    let known = ["host", "content-length", "connection", "accept-encoding", "cookie", "user-agent", "priority", "dnt", "pragma", "cache-control", "upgrade-insecure-requests", "te"];
    name.starts_with(':') || name.starts_with("sec-") || known.contains(&name.as_str())
}

/// 录下来的登录信息不能写进集合文件：第一个放进鉴权，密钥会存进钥匙串；其余的换成变量，自己再填。
fn guard(e: &mut Endpoint) {
    e.headers.retain_mut(|header| {
        let login = header.name.eq_ignore_ascii_case("authorization");
        if !login && !is_secret(&header.name) {
            return true;
        }
        if e.auth.kind != AuthKind::Inherit {
            let name = header.name.to_ascii_lowercase();
            header.value = if is_name(&name) { format!("{{{{{name}}}}}") } else { String::new() };
            return true;
        }
        let bearer = header.value.get(..7).filter(|head| login && head.eq_ignore_ascii_case("bearer ")).map(|_| header.value[7..].trim().to_string());
        e.auth = match bearer {
            Some(token) => simple(AuthKind::Bearer, String::new(), token),
            None => simple(AuthKind::Key, header.name.clone(), header.value.clone()),
        };
        false
    });
}

/// 有接口请求时只要接口请求，不要网页带出来的图片和脚本；一样的请求只留一个。
pub fn har(doc: &Value) -> Vec<Endpoint> {
    let entries: Vec<&Value> = doc["log"]["entries"].as_array().into_iter().flatten().collect();
    let kind = |entry: &Value| matches!(entry["_resourceType"].as_str(), Some("xhr" | "fetch" | "websocket"));
    let some = entries.iter().any(|entry| kind(entry));
    let asset = |entry: &Value| {
        let mime = entry["response"]["content"]["mimeType"].as_str().unwrap_or_default();
        ["image/", "font/", "video/", "audio/", "text/css"].iter().any(|head| mime.starts_with(head)) || mime.contains("javascript")
    };
    let mut seen = HashSet::new();
    let mut out = vec![];
    for entry in entries.into_iter().filter(|entry| if some { kind(entry) } else { !asset(entry) }) {
        let request = &entry["request"];
        let (raw, body) = (text(&request["url"]), &request["postData"]);
        let method = request["method"].as_str().unwrap_or("GET").to_uppercase();
        if method == "OPTIONS" || !(raw.starts_with("http") || is_socket(&raw)) || !seen.insert((method.clone(), raw.clone(), text(&body["text"]))) {
            continue;
        }
        let host = url::Url::parse(&raw).ok().and_then(|url| url.host_str().map(str::to_string)).unwrap_or_default();
        let (url, params) = split_query(&raw);
        let mut e = Endpoint { folder: join("HAR", &host), name: percent(&path_name(&url)), method, url, params, ..Default::default() };
        e.headers = rows(&request["headers"]).into_iter().filter(|h| !noise(&h.name)).collect();
        guard(&mut e);
        if is_socket(&e.url) {
            (e.protocol, e.method) = (Protocol::Ws, "GET".into());
            out.push(e);
            continue;
        }
        let mime = body["mimeType"].as_str().unwrap_or_default();
        let parts = body["params"].as_array().filter(|list| !list.is_empty());
        if mime.starts_with("multipart/") {
            e.kind = BodyKind::Multipart;
            let parts = parts.into_iter().flatten().map(|part| {
                let file = part["fileName"].as_str();
                Field { on: true, name: text(&part["name"]), value: file.map_or_else(|| text(&part["value"]), str::to_string), file: file.is_some(), mime: text(&part["contentType"]) }
            });
            e.form = parts.collect();
        } else if mime.starts_with("application/x-www-form-urlencoded") {
            e.kind = BodyKind::Form;
            e.form = form_fields(&text(&body["text"])).filter(|list| !list.is_empty()).unwrap_or_else(|| rows(&body["params"]).into_iter().map(Field::from).collect());
        } else {
            e.body = pretty(&text(&body["text"]));
        }
        // 表单的 Content-Type 发送时自己会带，录下来的分隔符已经没用了
        if e.kind.is_form() {
            e.headers.retain(|h| !is_type(&h.name));
        }
        out.push(e);
    }
    out
}

// ---- Insomnia ----

/// {{ _.name }} 换成 {{name}}。
fn plain_refs(value: &mut Value, pattern: &regex::Regex) {
    match value {
        Value::String(text) => {
            if text.contains("{{") {
                *text = pattern.replace_all(text, "{{$1}}").into_owned();
            }
        }
        Value::Array(list) => list.iter_mut().for_each(|v| plain_refs(v, pattern)),
        Value::Object(map) => map.values_mut().for_each(|v| plain_refs(v, pattern)),
        _ => {}
    }
}

/// 第 4 版是平铺的一串，按上级拼成和第 5 版一样的层级。
fn nest(all: &[Value], parent: &Value, depth: usize) -> Vec<Value> {
    if depth > 16 {
        return vec![];
    }
    let mut list: Vec<Value> = all.iter().filter(|r| r["parentId"] == *parent && matches!(r["_type"].as_str(), Some("request" | "request_group" | "websocket_request"))).cloned().collect();
    list.sort_by(|a, b| a["metaSortKey"].as_f64().unwrap_or_default().total_cmp(&b["metaSortKey"].as_f64().unwrap_or_default()));
    for item in &mut list {
        if item["_type"] == "request_group" {
            item["children"] = nest(all, &item["_id"], depth + 1).into();
        }
    }
    list
}

pub fn insomnia(doc: &Value) -> Vec<Endpoint> {
    let mut doc = doc.clone();
    if let Ok(pattern) = regex::Regex::new(r"\{\{\s*_\.([\w.-]+)\s*\}\}") {
        plain_refs(&mut doc, &pattern);
    }
    let mut out = vec![];
    if let Some(all) = doc["resources"].as_array() {
        for space in all.iter().filter(|r| r["_type"] == "workspace") {
            walk_insomnia(&nest(all, &space["_id"], 0), space["name"].as_str().unwrap_or("Insomnia"), &Value::Null, &[], 0, &mut out);
        }
    } else {
        let mut list = doc["collection"].as_array().cloned().unwrap_or_default();
        list.sort_by(|a, b| a["meta"]["sortKey"].as_f64().unwrap_or_default().total_cmp(&b["meta"]["sortKey"].as_f64().unwrap_or_default()));
        walk_insomnia(&list, doc["name"].as_str().unwrap_or("Insomnia"), &Value::Null, &[], 0, &mut out);
    }
    out
}

fn walk_insomnia(items: &[Value], folder: &str, auth: &Value, shared: &[Pair], depth: usize, out: &mut Vec<Endpoint>) {
    for item in items {
        let name = item["name"].as_str().unwrap_or("未命名");
        let own = &item["authentication"];
        let auth = if own["type"].is_string() { own } else { auth };
        if let Some(children) = item["children"].as_array() {
            if depth < 16 {
                let mut headers = rows(&item["headers"]);
                headers.extend(shared.iter().filter(|h| !headers.iter().any(|own| own.name.eq_ignore_ascii_case(&h.name))).cloned().collect::<Vec<_>>());
                walk_insomnia(children, &join(folder, name), auth, &headers, depth + 1, out);
            }
            continue;
        }
        let Some(raw) = item["url"].as_str() else { continue };
        let (url, mut params) = split_query(raw);
        params.extend(rows(&item["parameters"]));
        let note = [&item["description"], &item["meta"]["description"]].into_iter().find_map(|d| d.as_str()).unwrap_or_default().to_string();
        let mut e = Endpoint { folder: folder.into(), name: name.into(), method: item["method"].as_str().unwrap_or("GET").to_uppercase(), url, params, headers: rows(&item["headers"]), note, ..Default::default() };
        if is_socket(raw) || item["_type"] == "websocket_request" {
            e.protocol = Protocol::Ws;
        }
        share(&mut e, shared);
        let body = &item["body"];
        match body["mimeType"].as_str().unwrap_or_default() {
            "application/graphql" => {
                let query: Value = body["text"].as_str().and_then(|text| serde_json::from_str(text).ok()).unwrap_or_default();
                e.protocol = Protocol::Graphql;
                e.body = text(&query["query"]);
                e.variables = pretty(&text(&query["variables"]));
            }
            "application/x-www-form-urlencoded" => {
                e.kind = BodyKind::Form;
                e.form = rows(&body["params"]).into_iter().map(Field::from).collect();
            }
            "multipart/form-data" => {
                e.kind = BodyKind::Multipart;
                for (part, pair) in body["params"].as_array().into_iter().flatten().zip(rows(&body["params"])) {
                    let file = part["type"] == "file";
                    let value = if file { text(&part["fileName"]) } else { pair.value.clone() };
                    e.form.push(Field { file, value, ..pair.into() });
                }
            }
            _ if body["fileName"].is_string() => (e.kind, e.file) = (BodyKind::File, text(&body["fileName"])),
            mime => {
                e.body = pretty(&text(&body["text"]));
                if mime == "application/json" {
                    e.kind = BodyKind::Json;
                }
            }
        }
        if e.kind.is_form() {
            e.headers.retain(|h| !is_type(&h.name));
        }
        let get = |key: &str| text(&auth[key]);
        match auth["type"].as_str() {
            None => {}
            _ if auth["disabled"] == true => e.auth.kind = AuthKind::None,
            Some("none") => e.auth.kind = AuthKind::None,
            Some("bearer") => e.auth = simple(AuthKind::Bearer, String::new(), get("token")),
            Some("basic") => e.auth = simple(AuthKind::Basic, get("username"), get("password")),
            Some("apikey") => api_key(&mut e, get("key"), get("value"), auth["addTo"] == "queryParams"),
            Some("oauth2") => {
                let config = OAuth { token_url: get("accessTokenUrl"), auth_url: get("authorizationUrl"), scope: get("scope"), basic: auth["credentialsInBody"] != true, ..Default::default() };
                oauth(&mut e, &get("grantType"), simple(AuthKind::OAuth2, get("clientId"), get("clientSecret")), config);
            }
            _ => {}
        }
        out.push(e);
    }
}

// ---- Bruno ----

pub fn bruno(doc: &Value) -> Vec<Endpoint> {
    let mut out = vec![];
    let root = &doc["root"]["request"];
    walk_bruno(doc["items"].as_array(), doc["name"].as_str().unwrap_or("Bruno"), &root["auth"], &rows(&root["headers"]), 0, &mut out);
    out
}

fn walk_bruno(items: Option<&Vec<Value>>, folder: &str, auth: &Value, shared: &[Pair], depth: usize, out: &mut Vec<Endpoint>) {
    for item in items.into_iter().flatten() {
        let name = item["name"].as_str().unwrap_or("未命名");
        if item["items"].is_array() {
            if depth < 16 {
                let root = &item["root"]["request"];
                let auth = if matches!(root["auth"]["mode"].as_str(), None | Some("inherit")) { auth } else { &root["auth"] };
                let mut headers = rows(&root["headers"]);
                headers.extend(shared.iter().filter(|h| !headers.iter().any(|own| own.name.eq_ignore_ascii_case(&h.name))).cloned().collect::<Vec<_>>());
                walk_bruno(item["items"].as_array(), &join(folder, name), auth, &headers, depth + 1, out);
            }
            continue;
        }
        let request = &item["request"];
        let Some(raw) = request["url"].as_str() else { continue };
        let (mut url, mut params) = split_query(raw);
        // 地址里的 :id 换成填好的值，没填就换成同名的变量
        let path = |p: &&Value| p["type"] == "path";
        for p in request["params"].as_array().into_iter().flatten().filter(path) {
            let (name, value) = (text(&p["name"]), text(&p["value"]));
            let value = if value.is_empty() { format!("{{{{{name}}}}}") } else { value };
            url = url.split('/').map(|part| if part.strip_prefix(':') == Some(name.as_str()) { value.as_str() } else { part }).collect::<Vec<_>>().join("/");
        }
        let query: Vec<Value> = request["params"].as_array().into_iter().flatten().filter(|p| !path(p)).cloned().collect();
        if !query.is_empty() {
            params = rows(&query.into());
        }
        let note = [&request["docs"], &item["docs"]].into_iter().find_map(|d| d.as_str()).unwrap_or_default().to_string();
        let mut e = Endpoint { folder: folder.into(), name: name.into(), method: request["method"].as_str().unwrap_or("GET").to_uppercase(), url, params, headers: rows(&request["headers"]), note, ..Default::default() };
        if is_socket(raw) {
            e.protocol = Protocol::Ws;
        }
        share(&mut e, shared);
        let body = &request["body"];
        match body["mode"].as_str().unwrap_or("none") {
            "json" => (e.kind, e.body) = (BodyKind::Json, pretty(&text(&body["json"]))),
            "xml" => (e.kind, e.body) = (BodyKind::Xml, text(&body["xml"])),
            "text" => e.body = text(&body["text"]),
            "formUrlEncoded" => {
                e.kind = BodyKind::Form;
                e.form = rows(&body["formUrlEncoded"]).into_iter().map(Field::from).collect();
            }
            "multipartForm" => {
                e.kind = BodyKind::Multipart;
                for (part, pair) in body["multipartForm"].as_array().into_iter().flatten().zip(rows(&body["multipartForm"])) {
                    let field = Field { file: part["type"] == "file", mime: text(&part["contentType"]), ..pair.into() };
                    match &part["value"] {
                        // 一项可以选了好几个文件
                        Value::Array(list) => e.form.extend(list.iter().map(|path| Field { value: text(path), ..field.clone() })),
                        _ => e.form.push(field),
                    }
                }
            }
            "graphql" => {
                e.protocol = Protocol::Graphql;
                e.body = text(&body["graphql"]["query"]);
                e.variables = pretty(&text(&body["graphql"]["variables"]));
            }
            _ => {}
        }
        if e.kind.is_form() {
            e.headers.retain(|h| !is_type(&h.name));
        }
        let own = &request["auth"];
        let auth = if own["mode"] == "inherit" { auth } else { own };
        let get = |kind: &str, key: &str| text(&auth[kind][key]);
        match auth["mode"].as_str() {
            Some("none") => e.auth.kind = AuthKind::None,
            Some("bearer") => e.auth = simple(AuthKind::Bearer, String::new(), get("bearer", "token")),
            Some("basic") => e.auth = simple(AuthKind::Basic, get("basic", "username"), get("basic", "password")),
            Some("apikey") => api_key(&mut e, get("apikey", "key"), get("apikey", "value"), auth["apikey"]["placement"] == "queryparams"),
            Some("oauth2") => {
                let get = |key: &str| get("oauth2", key);
                let config = OAuth { token_url: get("accessTokenUrl"), auth_url: get("authorizationUrl"), scope: get("scope"), basic: get("credentialsPlacement") == "basic_auth_header", ..Default::default() };
                oauth(&mut e, &get("grantType"), simple(AuthKind::OAuth2, get("clientId"), get("clientSecret")), config);
            }
            _ => {}
        }
        out.push(e);
    }
}

pub fn is_bru(text: &str) -> bool {
    text.trim_start().strip_prefix("meta").is_some_and(|rest| rest.trim_start().starts_with('{'))
}

/// 一个 .bru 文件，先换成和导出的集合一样的结构。
pub fn bru(source: &str) -> Vec<Endpoint> {
    // 每一块从 名称 { 开始，到顶格的 } 结束，内容缩进两格
    let mut blocks: Vec<(String, String)> = vec![];
    let mut open = false;
    for line in source.lines() {
        if open {
            if line.trim_end() == "}" {
                open = false;
            } else if let Some((_, body)) = blocks.last_mut() {
                *body += line.strip_prefix("  ").unwrap_or(line);
                body.push('\n');
            }
        } else if let Some(name) = line.trim_end().strip_suffix('{') {
            blocks.push((name.trim().into(), String::new()));
            open = true;
        }
    }
    let find = |name: &str| blocks.iter().find(|(known, _)| known == name).map(|(_, body)| body.trim_end());
    let table = |name: &str| -> Vec<Value> {
        let lines = find(name).unwrap_or_default().lines().map(str::trim).filter(|line| !line.is_empty() && !line.starts_with('@'));
        lines
            .filter_map(|line| {
                let (name, value) = line.split_once(':')?;
                Some(json!({ "name": name.trim().trim_start_matches('~'), "value": value.trim(), "enabled": !line.starts_with('~') }))
            })
            .collect()
    };
    let field = |block: &str, name: &str| table(block).iter().find(|row| row["name"] == name).map(|row| text(&row["value"])).unwrap_or_default();
    let methods = ["get", "post", "put", "patch", "delete", "head", "options", "ws"];
    let Some(method) = methods.into_iter().find(|name| find(name).is_some()) else { return vec![] };
    let mut params = table("params:query");
    params.extend(table("params:path").into_iter().map(|mut row| {
        row["type"] = "path".into();
        row
    }));
    let parts = table("body:multipart-form").into_iter().map(|mut row| {
        let value = text(&row["value"]);
        if let Some(files) = value.strip_prefix("@file(").and_then(|rest| rest.split(')').next()) {
            row["type"] = "file".into();
            row["value"] = files.split('|').collect::<Vec<_>>().into();
        }
        row
    });
    let parts: Vec<Value> = parts.collect();
    let mode = match field(method, "body").as_str() {
        "formUrlEncoded" | "form-urlencoded" => "formUrlEncoded".to_string(),
        "multipartForm" | "multipart-form" => "multipartForm".to_string(),
        other => other.to_string(),
    };
    // 旧版本的 JSON 请求体这一块就叫 body
    let raw = find("body:json").or(find("body")).unwrap_or_default();
    let body = json!({
        "mode": mode,
        "json": raw,
        "xml": find("body:xml"),
        "text": find("body:text"),
        "formUrlEncoded": table("body:form-urlencoded"),
        "multipartForm": parts,
        "graphql": { "query": find("body:graphql"), "variables": find("body:graphql:vars") },
    });
    let own = |block: &str, names: &[(&str, &str)]| -> Value { names.iter().map(|(to, from)| (to.to_string(), Value::from(field(block, from)))).collect::<serde_json::Map<_, _>>().into() };
    let auth = json!({
        "mode": field(method, "auth"),
        "bearer": own("auth:bearer", &[("token", "token")]),
        "basic": own("auth:basic", &[("username", "username"), ("password", "password")]),
        "apikey": own("auth:apikey", &[("key", "key"), ("value", "value"), ("placement", "placement")]),
        "oauth2": own("auth:oauth2", &[("grantType", "grant_type"), ("accessTokenUrl", "access_token_url"), ("authorizationUrl", "authorization_url"), ("clientId", "client_id"), ("clientSecret", "client_secret"), ("scope", "scope"), ("credentialsPlacement", "credentials_placement")]),
    });
    let request = json!({ "url": field(method, "url"), "method": if method == "ws" { "get" } else { method }, "headers": table("headers"), "params": params, "body": body, "auth": auth, "docs": find("docs") });
    let item = json!({ "name": field("meta", "name"), "request": request });
    bruno(&json!({ "name": "Bruno", "items": [item] }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::import::parse;

    fn pairs(list: &[Pair]) -> Vec<(bool, &str, &str)> {
        list.iter().map(|p| (p.on, p.name.as_str(), p.value.as_str())).collect()
    }

    fn auth(e: &Endpoint) -> (AuthKind, &str, &str) {
        (e.auth.kind, &e.auth.name, &e.auth.secret)
    }

    #[test]
    fn har_files() {
        let request = |url: &str, kind: &str, headers: Value, body: Value| json!({ "_resourceType": kind, "request": { "method": "POST", "url": url, "headers": headers, "postData": body }, "response": { "content": { "mimeType": "application/json" } } });
        let headers = json!([{ "name": ":authority", "value": "a.cn" }, { "name": "Cookie", "value": "sid=1" }, { "name": "sec-fetch-mode", "value": "cors" }, { "name": "Authorization", "value": "Bearer t1" }, { "name": "X-Api-Key", "value": "k1" }, { "name": "X-A", "value": "1" }, { "name": "Content-Type", "value": "application/json" }]);
        let first = request("https://a.cn/v1/x?q=%E8%8C%B6", "fetch", headers, json!({ "mimeType": "application/json", "text": "{\"n\":1}" }));
        let form = request("https://a.cn/form", "xhr", json!([{ "name": "Authorization", "value": "Basic dTpw" }]), json!({ "mimeType": "application/x-www-form-urlencoded; charset=UTF-8", "text": "a=1&b=%E8%8C%B6" }));
        let upload = request("https://a.cn/up", "xhr", json!([{ "name": "content-type", "value": "multipart/form-data; boundary=x" }]), json!({ "mimeType": "multipart/form-data; boundary=x", "params": [{ "name": "n", "value": "1" }, { "name": "f", "fileName": "a.png", "contentType": "image/png" }] }));
        let page = request("https://a.cn/", "document", json!([]), Value::Null);
        let doc = json!({ "log": { "entries": [page, first, first, form, upload] } }).to_string();
        let list = parse(&doc).unwrap();
        assert_eq!(list.len(), 3, "网页本身和重复的不要");
        let e = &list[0];
        assert_eq!((e.folder.as_str(), e.name.as_str(), e.url.as_str(), e.body.as_str()), ("HAR/a.cn", "/v1/x", "https://a.cn/v1/x", "{\n  \"n\": 1\n}"));
        assert_eq!(pairs(&e.params), [(true, "q", "茶")]);
        assert_eq!(auth(e), (AuthKind::Bearer, "", "t1"));
        assert_eq!(pairs(&e.headers), [(true, "X-Api-Key", "{{x-api-key}}"), (true, "X-A", "1"), (true, "Content-Type", "application/json")]);
        // 写进文件的内容里不能有录下来的密钥
        let text: String = list.iter().map(crate::model::to_toml).collect();
        assert!(["t1", "k1", "dTpw", "sid"].iter().all(|secret| !text.contains(&format!("\"{secret}")) && !text.contains(&format!(" {secret}"))), "{text}");
        assert_eq!((list[1].kind, auth(&list[1])), (BodyKind::Form, (AuthKind::Key, "Authorization", "Basic dTpw")));
        assert_eq!((list[1].form[1].name.as_str(), list[1].form[1].value.as_str()), ("b", "茶"));
        assert_eq!((list[2].kind, list[2].headers.len()), (BodyKind::Multipart, 0));
        assert_eq!(list[2].form[1], Field { on: true, name: "f".into(), value: "a.png".into(), file: true, mime: "image/png".into() });
    }

    #[test]
    fn har_without_resource_types() {
        let entry = |url: &str, mime: &str| json!({ "request": { "method": "GET", "url": url, "headers": [] }, "response": { "content": { "mimeType": mime } } });
        let doc = json!({ "log": { "entries": [entry("https://a.cn/x", "application/json"), entry("https://a.cn/a.js", "text/javascript"), entry("https://a.cn/a.png", "image/png"), entry("data:x", "")] } });
        assert_eq!(har(&doc).len(), 1);
    }

    #[test]
    fn insomnia_v4() {
        let doc = json!({ "_type": "export", "__export_format": 4, "resources": [
            { "_id": "wrk", "_type": "workspace", "name": "会员" },
            { "_id": "g", "_type": "request_group", "parentId": "wrk", "name": "积分/A", "headers": [{ "name": "X", "value": "组" }, { "name": "Y", "value": "组" }], "authentication": { "type": "bearer", "token": "{{ _.token }}" } },
            { "_id": "r2", "_type": "request", "parentId": "g", "metaSortKey": 2, "name": "后", "method": "POST", "url": "{{ _.base }}/gql", "authentication": { "type": "none" }, "body": { "mimeType": "application/graphql", "text": "{\"query\":\"{ a }\",\"variables\":{\"k\":1}}" } },
            { "_id": "r1", "_type": "request", "parentId": "g", "metaSortKey": 1, "name": "先", "description": "说明", "method": "POST", "url": "{{ _.base }}/x?a=1", "headers": [{ "name": "x", "value": "自己" }], "parameters": [{ "name": "b", "value": "2", "disabled": true }], "authentication": {}, "body": { "mimeType": "application/json", "text": "{\"n\":1}" } },
            { "_id": "r3", "_type": "request", "parentId": "wrk", "name": "传", "method": "POST", "url": "http://a", "body": { "mimeType": "multipart/form-data", "params": [{ "name": "f", "type": "file", "fileName": "/a.png" }, { "name": "n", "value": "1" }] }, "authentication": { "type": "oauth2", "grantType": "authorization_code", "accessTokenUrl": "http://t", "authorizationUrl": "http://l", "clientId": "id", "clientSecret": "{{ _.s }}", "scope": "a", "credentialsInBody": true } }
        ] }).to_string();
        let list = parse(&doc).unwrap();
        let find = |name: &str| list.iter().find(|e| e.name == name).unwrap();
        let e = find("先");
        assert_eq!((e.folder.as_str(), e.url.as_str(), e.note.as_str(), e.kind), ("会员/积分_A", "{{base}}/x", "说明", BodyKind::Json));
        assert_eq!(pairs(&e.params), [(true, "a", "1"), (false, "b", "2")]);
        assert_eq!(pairs(&e.headers), [(true, "x", "自己"), (true, "Y", "组")]);
        assert_eq!(auth(e), (AuthKind::Bearer, "", "{{token}}"));
        let e = find("后");
        assert_eq!((e.protocol, e.body.as_str(), e.variables.as_str(), e.auth.kind), (Protocol::Graphql, "{ a }", "{\n  \"k\": 1\n}", AuthKind::None));
        assert!(list.iter().position(|e| e.name == "先") < list.iter().position(|e| e.name == "后"));
        let e = find("传");
        assert_eq!((e.form[0].file, e.form[0].value.as_str(), e.form[1].value.as_str()), (true, "/a.png", "1"));
        assert_eq!(auth(e), (AuthKind::OAuth2, "id", "{{s}}"));
        assert_eq!(e.oauth, OAuth { grant: Grant::Code, token_url: "http://t".into(), auth_url: "http://l".into(), scope: "a".into(), basic: false, ..Default::default() });
    }

    #[test]
    fn insomnia_v5() {
        let yaml = "type: collection.insomnia.rest/5.0\nname: 会员\ncollection:\n  - name: 二\n    url: ws://a/live\n    meta: {sortKey: 2}\n  - name: 组\n    meta: {sortKey: 1}\n    children:\n      - name: 一\n        url: '{{ _.base }}/x'\n        method: GET\n        meta: {description: 说明}\n        authentication: {type: apikey, key: k, value: v, addTo: queryParams}\n";
        let list = parse(yaml).unwrap();
        assert_eq!((list[0].folder.as_str(), list[0].url.as_str(), list[0].note.as_str()), ("会员/组", "{{base}}/x", "说明"));
        assert_eq!(pairs(&list[0].params), [(true, "k", "v")]);
        assert_eq!((list[1].protocol, list[1].folder.as_str()), (Protocol::Ws, "会员"));
    }

    #[test]
    fn bruno_collections() {
        let doc = json!({ "name": "会员", "version": "1", "root": { "request": { "headers": [{ "name": "X", "value": "根", "enabled": true }], "auth": { "mode": "basic", "basic": { "username": "u", "password": "{{p}}" } } } }, "items": [
            { "type": "folder", "name": "组", "root": { "request": { "auth": { "mode": "inherit" } } }, "items": [
                { "type": "http", "name": "改", "request": { "url": "{{base}}/u/:id/:no?a=1", "method": "put", "headers": [], "params": [{ "name": "a", "value": "1", "type": "query", "enabled": false }, { "name": "id", "value": "7", "type": "path" }, { "name": "no", "value": "", "type": "path" }], "body": { "mode": "formUrlEncoded", "formUrlEncoded": [{ "name": "k", "value": "v", "enabled": true }] }, "auth": { "mode": "inherit" }, "docs": "说明" } }
            ] },
            { "type": "http", "name": "令牌", "request": { "url": "http://a", "method": "GET", "body": { "mode": "none" }, "auth": { "mode": "oauth2", "oauth2": { "grantType": "client_credentials", "accessTokenUrl": "http://t", "clientId": "id", "clientSecret": "{{s}}", "scope": "a", "credentialsPlacement": "basic_auth_header" } } } }
        ] }).to_string();
        let list = parse(&doc).unwrap();
        let e = &list[0];
        assert_eq!((e.folder.as_str(), e.method.as_str(), e.url.as_str(), e.note.as_str()), ("会员/组", "PUT", "{{base}}/u/7/{{no}}", "说明"));
        assert_eq!((pairs(&e.params), pairs(&e.headers)), (vec![(false, "a", "1")], vec![(true, "X", "根")]));
        assert_eq!((e.kind, e.form[0].value.as_str(), auth(e)), (BodyKind::Form, "v", (AuthKind::Basic, "u", "{{p}}")));
        assert_eq!(auth(&list[1]), (AuthKind::OAuth2, "id", "{{s}}"));
        assert_eq!(list[1].oauth, OAuth { token_url: "http://t".into(), scope: "a".into(), basic: true, ..Default::default() });
    }

    #[test]
    fn bru_files() {
        let text = "meta {\n  name: 创建\n  type: http\n  seq: 1\n}\n\npost {\n  url: https://a.cn/x/:id?q=1\n  body: json\n  auth: bearer\n}\n\nparams:query {\n  q: 1\n  ~off: 2\n}\n\nparams:path {\n  id: 9\n}\n\nheaders {\n  X-Time: 10:30\n  ~X-Off: 1\n}\n\nauth:bearer {\n  token: {{token}}\n}\n\nbody:json {\n  {\n    \"a\": {\n      \"b\": 1\n    }\n  }\n}\n\ndocs {\n  # 说明\n}\n";
        let e = &parse(text).unwrap()[0];
        assert_eq!((e.name.as_str(), e.method.as_str(), e.url.as_str(), e.note.as_str()), ("创建", "POST", "https://a.cn/x/9", "# 说明"));
        assert_eq!(pairs(&e.params), [(true, "q", "1"), (false, "off", "2")]);
        assert_eq!(pairs(&e.headers), [(true, "X-Time", "10:30"), (false, "X-Off", "1")]);
        assert_eq!((auth(e), e.kind), ((AuthKind::Bearer, "", "{{token}}"), BodyKind::Json));
        assert_eq!(serde_json::from_str::<Value>(&e.body).unwrap(), json!({ "a": { "b": 1 } }));

        let upload = "meta {\n  name: 传\n}\n\npost {\n  url: http://a\n  body: multipartForm\n  auth: none\n}\n\nbody:multipart-form {\n  n: 1\n  f: @file(/a.png|/b.png)\n}\n";
        let e = &parse(upload).unwrap()[0];
        let form: Vec<_> = e.form.iter().map(|f| (f.name.as_str(), f.value.as_str(), f.file)).collect();
        assert_eq!((form, e.auth.kind), (vec![("n", "1", false), ("f", "/a.png", true), ("f", "/b.png", true)], AuthKind::None));
        assert!(parse("meta {\n  name: 空\n}\n").is_err());
    }
}
