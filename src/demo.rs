//! 测试用的本机服务，不编译进正式程序。

use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    sync::mpsc,
    thread,
    time::Duration,
};

const MENU: [(u64, &str, &str, u64); 4] =
    [(1, "拿铁", "coffee", 28), (2, "冷萃", "coffee", 32), (3, "燕麦曲奇", "bakery", 16), (4, "可颂", "bakery", 18)];

/// 启动服务并返回它的地址。
pub fn start() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").expect("无法启动示例服务");
    let port = listener.local_addr().expect("示例服务没有地址").port();
    thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            thread::spawn(move || handle(stream));
        }
    });
    format!("http://127.0.0.1:{port}")
}

/// 按顺序给出准备好的回答，并把收到的每个请求原样交出来。
pub fn script(replies: Vec<(u16, String)>) -> (String, mpsc::Receiver<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("无法启动示例服务");
    let port = listener.local_addr().expect("示例服务没有地址").port();
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        for (status, body) in replies {
            let Ok((stream, _)) = listener.accept() else { return };
            stream.set_read_timeout(Some(Duration::from_secs(5))).ok();
            let mut reader = BufReader::new(&stream);
            let (mut head, mut length) = (String::new(), 0);
            while !head.ends_with("\r\n\r\n") {
                let from = head.len();
                if reader.read_line(&mut head).is_ok_and(|n| n > 0) {
                    let line = head[from..].to_ascii_lowercase();
                    length = line.strip_prefix("content-length:").and_then(|n| n.trim().parse().ok()).unwrap_or(length);
                } else {
                    break;
                }
            }
            let mut data = vec![0; length];
            reader.read_exact(&mut data).ok();
            tx.send(head + &String::from_utf8_lossy(&data)).ok();
            reply(stream, status, "application/json", "", body.as_bytes());
        }
    });
    (format!("http://127.0.0.1:{port}"), rx)
}

fn handle(stream: TcpStream) -> Option<()> {
    stream.set_read_timeout(Some(Duration::from_secs(5))).ok()?;
    let mut reader = BufReader::new(stream.try_clone().ok()?).take(1024 * 1024);
    let mut line = String::new();
    reader.read_line(&mut line).ok()?;
    let mut parts = line.split_whitespace();
    let (method, target) = (parts.next()?.to_string(), parts.next()?.to_string());
    let (mut length, mut authorized, mut ws_key) = (0, false, None);
    loop {
        line.clear();
        reader.read_line(&mut line).ok()?;
        let Some((k, v)) = line.trim().split_once(':') else { break };
        if k.eq_ignore_ascii_case("content-length") {
            length = v.trim().parse::<usize>().ok()?.min(1024 * 1024);
        }
        if k.eq_ignore_ascii_case("authorization") {
            authorized = v.trim().split_once(' ').is_some_and(|(_, token)| !token.is_empty());
        }
        if k.eq_ignore_ascii_case("sec-websocket-key") {
            ws_key = Some(v.trim().to_string());
        }
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body).ok()?;

    let (path, query) = target.split_once('?').unwrap_or((&target, ""));
    match (path, ws_key) {
        ("/orders/live", Some(key)) => return order_feed(stream, &key),
        ("/kitchen/events", _) => return kitchen(stream),
        _ => {}
    }
    thread::sleep(Duration::from_millis(90)); // 模拟后端处理
    if path.starts_with("/orders") && !authorized {
        return reply(stream, 401, "application/json; charset=utf-8", "", error_body("unauthorized", "缺少访问令牌，请在“鉴权”里设置").as_bytes());
    }
    if (method.as_str(), path) == ("GET", "/menu/1/photo") {
        return reply(stream, 200, "image/svg+xml", "Content-Disposition: inline; filename=\"latte.svg\"\r\n", PHOTO.as_bytes());
    }
    if (method.as_str(), path) == ("GET", "/orders/export") {
        return reply(stream, 200, "text/csv; charset=utf-8", "Content-Disposition: attachment; filename=\"orders.csv\"\r\n", export(query).as_bytes());
    }
    let (status, value) = route(&method, path, query, &body);
    let text = if value.is_null() { String::new() } else { value.to_string() };
    reply(stream, status, "application/json; charset=utf-8", "", text.as_bytes())
}

fn error_body(code: &str, message: &str) -> String {
    json!({"error": {"code": code, "message": message}}).to_string()
}

const PHOTO: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="640" height="480" viewBox="0 0 320 240"><rect width="320" height="240" fill="#e9dfd0"/><circle cx="155" cy="120" r="98" fill="#fffaf2"/><rect x="208" y="106" width="66" height="28" rx="14" fill="#ffffff"/><circle cx="155" cy="120" r="72" fill="#ffffff"/><circle cx="155" cy="120" r="62" fill="#a8693a"/><path d="M155 164C126 142 112 125 118 106c6-17 28-17 37 0 9-17 31-17 37 0 6 19-8 36-37 58z" fill="#f6e6cf"/></svg>"##;

fn export(query: &str) -> String {
    let status = query.split('&').find_map(|p| p.strip_prefix("status="));
    let mut out = "订单号,状态,桌号,商品,合计,创建时间\n".to_string();
    for o in orders().iter().filter(|o| status.is_none_or(|s| o["status"] == s)) {
        let items: Vec<_> = o["items"].as_array().into_iter().flatten().filter_map(|i| Some(format!("{} x{}", MENU.iter().find(|m| i["menuId"] == m.0)?.1, i["qty"]))).collect();
        out += &format!("{},{},{},\"{}\",{},{}\n", o["id"].as_str().unwrap_or_default(), o["status"].as_str().unwrap_or_default(), o["table"], items.join(", "), o["total"], o["createdAt"].as_str().unwrap_or_default());
    }
    out
}

fn order_feed(mut stream: TcpStream, key: &str) -> Option<()> {
    use tungstenite::{Error, Message, WebSocket, handshake::derive_accept_key, protocol::Role};
    write!(stream, "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {}\r\n\r\n", derive_accept_key(key.as_bytes())).ok()?;
    stream.set_read_timeout(Some(Duration::from_millis(1500))).ok()?;
    let mut ws = WebSocket::from_raw_socket(stream, Role::Server, None);
    let feed = [r#"{"type":"order.created","id":"ord_1044","table":5}"#, r#"{"type":"order.updated","id":"ord_1041","status":"done"}"#];
    let mut n = 0;
    loop {
        let message = match ws.read() {
            Ok(Message::Text(text)) => json!({"type": "pong", "echo": serde_json::from_str(&text).unwrap_or(Value::String(text.to_string()))}).to_string(),
            Ok(_) => continue,
            Err(Error::Io(e)) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {
                n += 1;
                feed[n % 2].into()
            }
            Err(_) => return None,
        };
        ws.send(Message::text(message)).ok()?;
    }
}

fn kitchen(mut stream: TcpStream) -> Option<()> {
    write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-store\r\nTransfer-Encoding: chunked\r\n\r\n").ok()?;
    let steps = [("grind", "ord_1042"), ("pour", "ord_1042"), ("ready", "ord_1041")];
    for n in 0.. {
        let (step, order) = steps[n % 3];
        let event = format!("event: {step}\ndata: {}\n\n", json!({"order": order, "station": n % 2 + 1}));
        write!(stream, "{:x}\r\n{event}\r\n", event.len()).ok()?;
        stream.flush().ok()?;
        thread::sleep(Duration::from_millis(1300));
    }
    None
}

fn reply(mut stream: TcpStream, status: u16, kind: &str, extra: &str, body: &[u8]) -> Option<()> {
    let reason = match status {
        200 => "OK",
        201 => "Created",
        204 => "No Content",
        400 => "Bad Request",
        401 => "Unauthorized",
        404 => "Not Found",
        409 => "Conflict",
        _ => "Unprocessable Entity",
    };
    write!(stream, "HTTP/1.1 {status} {reason}\r\nContent-Type: {kind}\r\n{extra}Server: roundtrip-demo\r\nConnection: close\r\n").ok()?;
    if status != 204 {
        write!(stream, "Content-Length: {}\r\n", body.len()).ok()?;
    }
    write!(stream, "\r\n").ok()?;
    let (a, b) = body.split_at(body.len() / 2);
    stream.write_all(a).ok()?;
    stream.flush().ok()?;
    thread::sleep(Duration::from_millis(12));
    stream.write_all(b).ok()
}

fn orders() -> Vec<Value> {
    vec![
        json!({"id":"ord_1042","status":"brewing","table":7,"items":[{"menuId":1,"qty":2},{"menuId":4,"qty":1}],"total":74,"createdAt":"2026-12-23T09:41:08+08:00"}),
        json!({"id":"ord_1041","status":"brewing","table":3,"items":[{"menuId":2,"qty":1}],"total":32,"createdAt":"2026-12-23T09:38:52+08:00"}),
        json!({"id":"ord_1040","status":"done","table":12,"items":[{"menuId":3,"qty":3}],"total":48,"createdAt":"2026-12-23T09:30:15+08:00"}),
    ]
}

fn route(method: &str, path: &str, query: &str, body: &[u8]) -> (u16, Value) {
    let param = |name: &str| query.split('&').filter_map(|p| p.split_once('=')).find(|(k, _)| *k == name).map(|(_, v)| v);
    let error = |status, code: &str, message: &str| (status, json!({"error": {"code": code, "message": message}}));
    match (method, path) {
        ("GET", "/menu") => {
            let rows = MENU.iter().filter(|m| param("category").is_none_or(|c| c == m.2));
            (200, json!({"data": rows.map(|m| json!({"id": m.0, "name": m.1, "category": m.2, "price": m.3})).collect::<Vec<_>>()}))
        }
        ("POST", "/auth/token") => (200, json!({"access_token": "sample_access_token", "token_type": "Bearer", "expires_in": 3600})),
        ("POST", "/graphql") => {
            let Ok(input) = serde_json::from_slice::<Value>(body) else { return error(400, "bad_json", "请求体不是有效的 JSON") };
            let query = input["query"].as_str().unwrap_or_default();
            let mut shop = serde_json::Map::new();
            for (name, value) in [("name", json!("街角咖啡")), ("openOrders", json!(2)), ("revenue", json!(154)), ("day", input["variables"]["day"].clone())] {
                if query.split_once('{').is_some_and(|(_, q)| q.split(|c: char| !c.is_alphanumeric()).any(|w| w == name)) {
                    shop.insert(name.into(), value);
                }
            }
            (200, json!({"data": {"shop": shop}}))
        }
        ("GET", "/orders") => {
            let mut rows = orders();
            rows.retain(|o| param("status").is_none_or(|s| o["status"] == s) && param("table").is_none_or(|t| o["table"].to_string() == t));
            let total = rows.len();
            rows.truncate(param("limit").and_then(|l| l.parse().ok()).unwrap_or(20));
            (200, json!({"data": rows, "total": total, "nextCursor": null}))
        }
        ("POST", "/orders") => {
            let Ok(input) = serde_json::from_slice::<Value>(body) else { return error(400, "bad_json", "请求体不是有效的 JSON") };
            let Some(items) = input["items"].as_array().filter(|i| !i.is_empty()) else { return error(422, "items_required", "items 不能为空") };
            let mut total = 0;
            for item in items {
                let Some(menu) = MENU.iter().find(|m| item["menuId"] == m.0) else { return error(422, "unknown_menu", "菜单里没有这个编号") };
                total += menu.3.saturating_mul(item["qty"].as_u64().unwrap_or(1).min(1000));
            }
            (201, json!({"id": "ord_1043", "status": "queued", "table": input["table"], "items": items, "total": total}))
        }
        (_, _) => {
            let Some(mut order) = path.strip_prefix("/orders/").and_then(|id| orders().into_iter().find(|o| o["id"] == id)) else {
                return error(404, "not_found", "没有这个接口或订单");
            };
            match method {
                "GET" => (200, order),
                "DELETE" if order["status"] == "brewing" => error(409, "already_brewing", "订单已开始制作，不能取消"),
                "DELETE" => (204, Value::Null),
                "PATCH" => {
                    let Ok(Value::Object(patch)) = serde_json::from_slice(body) else { return error(400, "bad_json", "请求体不是有效的 JSON 对象") };
                    patch.into_iter().for_each(|(k, v)| order[k] = v);
                    (200, order)
                }
                _ => error(404, "not_found", "没有这个接口或订单"),
            }
        }
    }
}
