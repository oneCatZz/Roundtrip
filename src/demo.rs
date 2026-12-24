//! 内置的示例服务，只监听本机，让样板打开就有真实接口可以请求。

use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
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

fn handle(mut stream: TcpStream) -> Option<()> {
    stream.set_read_timeout(Some(Duration::from_secs(5))).ok()?;
    let mut reader = BufReader::new(stream.try_clone().ok()?).take(1024 * 1024);
    let mut line = String::new();
    reader.read_line(&mut line).ok()?;
    let mut parts = line.split_whitespace();
    let (method, target) = (parts.next()?.to_string(), parts.next()?.to_string());
    let mut length = 0;
    loop {
        line.clear();
        reader.read_line(&mut line).ok()?;
        let Some((k, v)) = line.trim().split_once(':') else { break };
        if k.eq_ignore_ascii_case("content-length") {
            length = v.trim().parse::<usize>().ok()?.min(1024 * 1024);
        }
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body).ok()?;

    thread::sleep(Duration::from_millis(90)); // 模拟后端处理
    let (path, query) = target.split_once('?').unwrap_or((&target, ""));
    let (status, reply) = route(&method, path, query, &body);
    let reason = match status {
        200 => "OK",
        201 => "Created",
        204 => "No Content",
        400 => "Bad Request",
        404 => "Not Found",
        409 => "Conflict",
        _ => "Unprocessable Entity",
    };
    let text = if reply.is_null() { String::new() } else { reply.to_string() };
    write!(stream, "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json; charset=utf-8\r\nServer: roundtrip-demo\r\nConnection: close\r\n").ok()?;
    if status != 204 {
        write!(stream, "Content-Length: {}\r\n", text.len()).ok()?;
    }
    write!(stream, "\r\n").ok()?;
    let (a, b) = text.as_bytes().split_at(text.len() / 2);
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
