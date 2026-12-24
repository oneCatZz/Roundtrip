//! 一个小型 HTTP/1.1 客户端：分段记录每一步耗时，给“往返条”用。
//! 在后台线程调用；不支持代理、重定向、压缩和 HTTP/2。

use std::{
    io::{ErrorKind, Read, Write},
    net::{TcpStream, ToSocketAddrs},
    sync::Arc,
    time::{Duration, Instant},
};

const TIMEOUT: Duration = Duration::from_secs(30);
const MAX_BODY: usize = 20 * 1024 * 1024;

#[derive(Clone, Default)]
pub struct Request {
    pub method: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: String,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Phase {
    Dns,
    Tcp,
    Tls,
    Send,
    Wait,
    Download,
}

#[derive(Clone)]
pub struct Response {
    pub status: u16,
    pub reason: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    pub timing: Vec<(Phase, Duration)>,
}

impl Response {
    pub fn total(&self) -> Duration {
        self.timing.iter().map(|(_, d)| *d).sum()
    }
}

fn find<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
}

trait Stream: Read + Write {}
impl<T: Read + Write> Stream for T {}

pub fn tls_config() -> Arc<rustls::ClientConfig> {
    let roots = rustls::RootCertStore { roots: webpki_roots::TLS_SERVER_ROOTS.to_vec() };
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let builder = rustls::ClientConfig::builder_with_provider(provider).with_safe_default_protocol_versions().expect("内置 TLS 版本可用");
    Arc::new(builder.with_root_certificates(roots).with_no_client_auth())
}

pub fn send(request: &Request, tls: Arc<rustls::ClientConfig>) -> Result<Response, String> {
    let (secure, host, port, path) = split_url(&request.url)?;
    let mut timing = Vec::new();
    let mut mark = Instant::now();
    let mut lap = |phase| {
        let now = Instant::now();
        timing.push((phase, now - mark));
        mark = now;
    };

    let addresses: Vec<_> =
        (host.as_str(), port).to_socket_addrs().map_err(|_| format!("找不到主机 {host}"))?.collect();
    lap(Phase::Dns);

    let mut last = None;
    let socket = addresses
        .iter()
        .find_map(|address| match TcpStream::connect_timeout(address, Duration::from_secs(10)) {
            Ok(socket) => Some(socket),
            Err(error) => {
                last = Some(error);
                None
            }
        })
        .ok_or_else(|| match last {
            Some(error) => format!("连不上 {host}:{port}（{}）", explain(&error)),
            None => format!("{host} 没有可用的地址"),
        })?;
    let setup = |e: std::io::Error| format!("网络设置失败：{e}");
    socket.set_read_timeout(Some(TIMEOUT)).map_err(setup)?;
    socket.set_write_timeout(Some(TIMEOUT)).map_err(setup)?;
    socket.set_nodelay(true).map_err(setup)?;
    lap(Phase::Tcp);

    let mut stream: Box<dyn Stream> = if secure {
        let name = rustls::pki_types::ServerName::try_from(host.clone()).map_err(|_| format!("主机名无效：{host}"))?;
        let connection = rustls::ClientConnection::new(tls, name).map_err(|e| e.to_string())?;
        let mut stream = rustls::StreamOwned::new(connection, socket);
        while stream.conn.is_handshaking() {
            stream.conn.complete_io(&mut stream.sock).map_err(|e| format!("TLS 握手失败：{e}"))?;
        }
        lap(Phase::Tls);
        Box::new(stream)
    } else {
        Box::new(socket)
    };

    stream.write_all(&encode(request, secure, &host, port, &path)?).map_err(|e| format!("发送失败：{}", explain(&e)))?;
    stream.flush().map_err(|e| format!("发送失败：{}", explain(&e)))?;
    lap(Phase::Send);

    // 先读完响应头，跳过 1xx
    let mut data = Vec::new();
    let mut chunk = [0u8; 16 * 1024];
    let mut first = true;
    let (status, reason, headers) = loop {
        if let Some(end) = data.windows(4).position(|w| w == b"\r\n\r\n") {
            let head = parse_head(&String::from_utf8_lossy(&data[..end]))?;
            data.drain(..end + 4);
            if (100..200).contains(&head.0) {
                continue;
            }
            break head;
        }
        if data.len() > 256 * 1024 {
            return Err("响应头过大".into());
        }
        let n = stream.read(&mut chunk).map_err(|e| format!("读取响应失败：{}", explain(&e)))?;
        if n == 0 {
            return Err("服务端没有返回内容就断开了".into());
        }
        if first {
            first = false;
            lap(Phase::Wait);
        }
        data.extend_from_slice(&chunk[..n]);
    };

    let chunked = find(&headers, "transfer-encoding").is_some_and(|v| v.to_ascii_lowercase().contains("chunked"));
    let length = find(&headers, "content-length").and_then(|v| v.parse::<usize>().ok());
    let empty = status == 204 || status == 304 || request.method == "HEAD";
    let body = loop {
        if empty {
            break Vec::new();
        }
        if chunked {
            if let Some(body) = decode_chunks(&data)? {
                break body;
            }
        } else if let Some(length) = length
            && data.len() >= length
        {
            data.truncate(length);
            break data;
        }
        if data.len() > MAX_BODY {
            return Err("响应超过 20 MB，样板没有读完".into());
        }
        match stream.read(&mut chunk) {
            Ok(n) if n > 0 => data.extend_from_slice(&chunk[..n]),
            // 没有声明长度时，断开就是结尾
            Ok(_) if !chunked && length.is_none() => break data,
            Err(e) if e.kind() == ErrorKind::UnexpectedEof && !chunked && length.is_none() => break data,
            Ok(_) => return Err("连接提前断开，响应不完整".into()),
            Err(e) => return Err(format!("读取响应失败：{}", explain(&e))),
        }
    };
    lap(Phase::Download);
    Ok(Response { status, reason, headers, body, timing })
}

fn explain(error: &std::io::Error) -> String {
    match error.kind() {
        ErrorKind::ConnectionRefused => "对方拒绝连接".into(),
        ErrorKind::TimedOut | ErrorKind::WouldBlock => "超时".into(),
        ErrorKind::ConnectionReset => "连接被重置".into(),
        _ => error.to_string(),
    }
}

fn split_url(url: &str) -> Result<(bool, String, u16, String), String> {
    let (secure, rest) = if let Some(rest) = url.strip_prefix("https://") {
        (true, rest)
    } else if let Some(rest) = url.strip_prefix("http://") {
        (false, rest)
    } else {
        return Err("地址要以 http:// 或 https:// 开头".into());
    };
    let rest = rest.split('#').next().unwrap_or_default();
    let cut = rest.find(['/', '?']).unwrap_or(rest.len());
    let (authority, path) = rest.split_at(cut);
    let default = if secure { 443 } else { 80 };
    let bad_port = || "端口无效".to_string();
    let (host, port) = if let Some(v6) = authority.strip_prefix('[') {
        let (host, tail) = v6.split_once(']').ok_or("IPv6 地址缺少 ]")?;
        (host, tail.strip_prefix(':').map(|p| p.parse().map_err(|_| bad_port())).transpose()?.unwrap_or(default))
    } else {
        match authority.rsplit_once(':') {
            Some((host, port)) => (host, port.parse().map_err(|_| bad_port())?),
            None => (authority, default),
        }
    };
    if host.is_empty() || host.contains(['@', ' ']) {
        return Err("地址里的主机名无效".into());
    }
    let mut path = if path.starts_with('/') { path.to_string() } else { format!("/{path}") };
    path = path.bytes().fold(String::new(), |mut out, b| {
        if b.is_ascii_graphic() { out.push(b as char) } else { out.push_str(&format!("%{b:02X}")) }
        out
    });
    Ok((secure, host.to_string(), port, path))
}

fn encode(r: &Request, secure: bool, host: &str, port: u16, path: &str) -> Result<Vec<u8>, String> {
    let host = if host.contains(':') { format!("[{host}]") } else { host.to_string() };
    let host = if port == if secure { 443 } else { 80 } { host } else { format!("{host}:{port}") };
    let mut head = format!("{} {path} HTTP/1.1\r\n", r.method);
    let mut put = |k: &str, v: &str| {
        // 防止换行混进请求头
        if k.is_empty() || !k.bytes().all(|b| b.is_ascii_graphic() && b != b':') || v.contains(['\r', '\n']) {
            return Err(format!("请求头 {k} 无效"));
        }
        head.push_str(&format!("{k}: {v}\r\n"));
        Ok(())
    };
    let defaults = [("Host", host.as_str()), ("User-Agent", "Roundtrip/0.1"), ("Accept", "*/*"), ("Accept-Encoding", "identity"), ("Connection", "close")];
    for (k, v) in defaults {
        if find(&r.headers, k).is_none() {
            put(k, v)?;
        }
    }
    for (k, v) in &r.headers {
        put(k, v)?;
    }
    if (!r.body.is_empty() || matches!(r.method.as_str(), "POST" | "PUT" | "PATCH")) && find(&r.headers, "Content-Length").is_none() {
        put("Content-Length", &r.body.len().to_string())?;
    }
    head.push_str("\r\n");
    let mut out = head.into_bytes();
    out.extend_from_slice(r.body.as_bytes());
    Ok(out)
}

type Head = (u16, String, Vec<(String, String)>);

fn parse_head(head: &str) -> Result<Head, String> {
    let mut lines = head.split("\r\n");
    let mut first = lines.next().unwrap_or_default().splitn(3, ' ');
    let version = first.next().unwrap_or_default();
    let status = first.next().and_then(|s| s.parse().ok());
    let (true, Some(status)) = (version.starts_with("HTTP/"), status) else {
        return Err("对方返回的不是 HTTP 响应".into());
    };
    let headers = lines.filter_map(|l| l.split_once(':')).map(|(k, v)| (k.trim().to_string(), v.trim().to_string())).collect();
    Ok((status, first.next().unwrap_or_default().to_string(), headers))
}

/// 数据还没收全时返回 `None`。
fn decode_chunks(mut data: &[u8]) -> Result<Option<Vec<u8>>, String> {
    let mut out = Vec::new();
    loop {
        let Some(end) = data.windows(2).position(|w| w == b"\r\n") else { return Ok(None) };
        let size = std::str::from_utf8(&data[..end]).ok().and_then(|s| usize::from_str_radix(s.split(';').next()?.trim(), 16).ok());
        let size = size.filter(|s| *s <= MAX_BODY).ok_or("分块长度无效")?;
        data = &data[end + 2..];
        if size == 0 {
            return Ok(Some(out));
        }
        if data.len() < size + 2 {
            return Ok(None);
        }
        out.extend_from_slice(&data[..size]);
        data = &data[size + 2..];
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn get(url: String) -> Request {
        Request { method: "GET".into(), url, ..Default::default() }
    }

    #[test]
    fn urls() {
        assert_eq!(split_url("https://a.cn/x?q=茶 1#f").unwrap(), (true, "a.cn".into(), 443, "/x?q=%E8%8C%B6%201".into()));
        assert_eq!(split_url("http://[::1]:81").unwrap(), (false, "::1".into(), 81, "/".into()));
        assert!(split_url("ftp://a").is_err() && split_url("http://").is_err());
    }

    #[test]
    fn chunks() {
        assert_eq!(decode_chunks(b"3\r\nabc\r\n2;x\r\nde\r\n0\r\n\r\n").unwrap().unwrap(), b"abcde");
        assert!(decode_chunks(b"3\r\nab").unwrap().is_none());
        assert!(decode_chunks(b"zz\r\n").is_err());
    }

    #[test]
    fn header_injection_is_refused() {
        let mut r = get(crate::demo::start());
        r.headers.push(("X".into(), "a\r\nY: b".into()));
        assert!(send(&r, tls_config()).is_err());
    }

    #[test]
    fn demo_server() {
        let base = crate::demo::start();
        let r = send(&get(format!("{base}/orders?status=brewing&limit=1")), tls_config()).unwrap();
        let v: serde_json::Value = serde_json::from_slice(&r.body).unwrap();
        assert_eq!((r.status, v["total"].as_u64(), v["data"].as_array().unwrap().len()), (200, Some(2), 1));
        let order = |body: &str| send(&Request { method: "POST".into(), url: format!("{base}/orders"), body: body.into(), ..Default::default() }, tls_config()).unwrap().status;
        assert_eq!((order(r#"{"items":[{"menuId":1,"qty":2}]}"#), order(r#"{"items":[]}"#), order("{")), (201, 422, 400));
        let del = Request { method: "DELETE".into(), url: format!("{base}/orders/ord_1040"), ..Default::default() };
        assert_eq!(send(&del, tls_config()).unwrap().status, 204);
        assert!(send(&get("http://127.0.0.1:1/".into()), tls_config()).is_err());
    }

    /// 用自签名证书在本机跑一次完整的 TLS 请求；没有 openssl 时跳过。
    #[test]
    fn tls_round_trip() {
        use rustls::pki_types::{CertificateDer, pem::PemObject};
        use std::process::{Command, Stdio};
        let dir = std::env::temp_dir().join(format!("roundtrip-tls-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (cert, key) = (dir.join("c.pem"), dir.join("k.pem"));
        let made = Command::new("openssl").args(["req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "2", "-subj", "/CN=localhost", "-addext", "subjectAltName=DNS:localhost", "-addext", "basicConstraints=critical,CA:FALSE", "-keyout"]).arg(&key).arg("-out").arg(&cert).stderr(Stdio::null()).status();
        if !made.is_ok_and(|s| s.success()) {
            return;
        }
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let mut server = Command::new("openssl").args(["s_server", "-quiet", "-www", "-accept", &port.to_string(), "-cert"]).arg(&cert).arg("-key").arg(&key).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap();
        std::thread::sleep(Duration::from_millis(400));
        let url = format!("https://localhost:{port}/");
        let mut roots = rustls::RootCertStore::empty();
        roots.add(CertificateDer::from_pem_file(&cert).unwrap()).unwrap();
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let trusted = rustls::ClientConfig::builder_with_provider(provider).with_safe_default_protocol_versions().unwrap().with_root_certificates(roots).with_no_client_auth();
        let good = send(&get(url.clone()), Arc::new(trusted));
        let refused = send(&get(url), tls_config());
        server.kill().unwrap();
        server.wait().unwrap();
        std::fs::remove_dir_all(dir).ok();
        let good = good.unwrap();
        assert_eq!(good.status, 200);
        assert!(good.timing.iter().any(|(p, _)| *p == Phase::Tls) && !good.body.is_empty());
        assert!(refused.is_err_and(|e| e.contains("TLS")), "不受信任的证书必须被拒绝");
    }
}
