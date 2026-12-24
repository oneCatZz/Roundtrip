//! 一个小型 HTTP/1.1 客户端：分段记录每一步耗时，给“往返条”用。
//! 在后台线程调用；不支持代理、重定向、压缩和 HTTP/2。

use std::{
    io::{ErrorKind, Read, Write},
    net::{TcpStream, ToSocketAddrs},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

const TIMEOUT: Duration = Duration::from_secs(30);
const MAX_BODY: usize = 20 * 1024 * 1024;

#[derive(Clone, Debug, Default)]
pub struct Request {
    pub method: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Body,
}

#[derive(Clone, Debug)]
pub enum Body {
    Text(String),
    File(PathBuf),
    Form { boundary: String, parts: Vec<Part> },
}

/// multipart 表单里的一项；`mime` 为空就不写 Content-Type。
#[derive(Clone, Debug)]
pub struct Part {
    pub name: String,
    pub content: Piece,
    pub mime: String,
}

/// 请求体按顺序拆成的小段。文件到发送时才边读边发，不会整个放进内存。
#[derive(Clone, Debug)]
pub enum Piece {
    Text(String),
    File(PathBuf),
}

impl Default for Body {
    fn default() -> Self {
        Self::Text(String::new())
    }
}

impl From<String> for Body {
    fn from(text: String) -> Self {
        Self::Text(text)
    }
}

impl From<&str> for Body {
    fn from(text: &str) -> Self {
        Self::Text(text.into())
    }
}

/// 当文字用；文件和 multipart 表单没有对应的文字。
impl std::ops::Deref for Body {
    type Target = str;

    fn deref(&self) -> &str {
        if let Self::Text(text) = self { text } else { "" }
    }
}

impl Body {
    fn pieces(&self) -> Vec<Piece> {
        let (boundary, parts) = match self {
            Self::Text(text) => return vec![Piece::Text(text.clone())],
            Self::File(path) => return vec![Piece::File(path.clone())],
            Self::Form { boundary, parts } => (boundary, parts),
        };
        // 名称里的引号和换行会破坏格式，和浏览器一样转义
        let safe = |text: &str| text.replace('"', "%22").replace('\r', "%0D").replace('\n', "%0A");
        let mut out = vec![];
        for part in parts {
            let mut head = format!("--{boundary}\r\nContent-Disposition: form-data; name=\"{}\"", safe(&part.name));
            if let Piece::File(path) = &part.content {
                head += &format!("; filename=\"{}\"", safe(&short_name(path)));
            }
            if !part.mime.is_empty() {
                head += &format!("\r\nContent-Type: {}", part.mime.replace(['\r', '\n'], " "));
            }
            out.extend([Piece::Text(head + "\r\n\r\n"), part.content.clone(), Piece::Text("\r\n".into())]);
        }
        out.push(Piece::Text(format!("--{boundary}--\r\n")));
        out
    }
}

impl Piece {
    fn size(&self) -> Result<u64, String> {
        match self {
            Self::Text(text) => Ok(text.len() as u64),
            Self::File(path) => std::fs::metadata(path).ok().filter(|m| m.is_file()).map(|m| m.len()).ok_or_else(|| unreadable(path)),
        }
    }
}

fn total(pieces: &[Piece]) -> Result<u64, String> {
    pieces.iter().map(Piece::size).sum()
}

fn unreadable(path: &Path) -> String {
    format!("读不到文件 {}", path.display())
}

fn short_name(path: &Path) -> String {
    path.file_name().unwrap_or_default().to_string_lossy().into_owned()
}

/// 实际发出的内容：请求行、包含默认值的全部请求头和请求体。
pub struct Sent {
    pub line: String,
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

    pub fn header(&self, name: &str) -> Option<&str> {
        find(&self.headers, name)
    }
}

fn find<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
}

trait Stream: Read + Write + Send {}
impl<T: Read + Write + Send> Stream for T {}

pub fn tls_config() -> Arc<rustls::ClientConfig> {
    let roots = rustls::RootCertStore { roots: webpki_roots::TLS_SERVER_ROOTS.to_vec() };
    #[allow(deprecated)] // 后量子算法要换成体积大得多的 aws-lc
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let builder = rustls::ClientConfig::builder_with_provider(provider).with_safe_default_protocol_versions().expect("内置 TLS 版本可用");
    Arc::new(builder.with_root_certificates(roots).with_no_client_auth())
}

struct Target {
    secure: bool,
    host: String,
    port: u16,
    path: String,
}

/// 建立连接；每完成一个阶段调用一次 `lap`。另外返回底层套接字，用来改超时。
fn connect(url: &str, tls: Arc<rustls::ClientConfig>, lap: &mut dyn FnMut(Phase)) -> Result<(Box<dyn Stream>, TcpStream, Target), String> {
    let (secure, host, port, path) = split_url(url)?;
    let addresses: Vec<_> = (host.as_str(), port).to_socket_addrs().map_err(|_| format!("找不到主机 {host}"))?.collect();
    lap(Phase::Dns);

    let mut last = None;
    let socket = addresses
        .iter()
        .find_map(|address| TcpStream::connect_timeout(address, Duration::from_secs(10)).map_err(|e| last = Some(e)).ok())
        .ok_or_else(|| match last {
            Some(error) => format!("连不上 {host}:{port}（{}）", explain(&error)),
            None => format!("{host} 没有可用的地址"),
        })?;
    let setup = |e: std::io::Error| format!("网络设置失败：{e}");
    socket.set_read_timeout(Some(TIMEOUT)).map_err(setup)?;
    socket.set_write_timeout(Some(TIMEOUT)).map_err(setup)?;
    socket.set_nodelay(true).map_err(setup)?;
    let handle = socket.try_clone().map_err(setup)?;
    lap(Phase::Tcp);

    let stream: Box<dyn Stream> = if secure {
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
    Ok((stream, handle, Target { secure, host, port, path }))
}

/// 发送并读完响应。响应是事件流时不等它结束：先返回没有正文的响应，事件由 `Feed` 接着读。
pub fn open(request: &Request, tls: Arc<rustls::ClientConfig>) -> Result<(Response, Option<Feed>), String> {
    let mut timing = Vec::new();
    let mut mark = Instant::now();
    let mut lap = |phase| {
        let now = Instant::now();
        timing.push((phase, now - mark));
        mark = now;
    };
    // 文件读不到就不用连了
    let pieces = request.body.pieces();
    let size = total(&pieces)?;
    let (mut stream, socket, target) = connect(&request.url, tls, &mut lap)?;
    let failed = |e: std::io::Error| format!("发送失败：{}", explain(&e));
    let mut out = encode(request, &target, size)?;
    for piece in &pieces {
        match piece {
            Piece::Text(text) => out.extend_from_slice(text.as_bytes()),
            Piece::File(path) => {
                stream.write_all(&out).map_err(failed)?;
                out.clear();
                let (file, size) = (std::fs::File::open(path).map_err(|_| unreadable(path))?, piece.size()?);
                if std::io::copy(&mut file.take(size), &mut stream).map_err(failed)? != size {
                    return Err(format!("文件 {} 在发送途中变了", path.display()));
                }
            }
        }
    }
    stream.write_all(&out).map_err(failed)?;
    stream.flush().map_err(failed)?;
    lap(Phase::Send);

    let mut data = Vec::new();
    let mut chunk = [0u8; 16 * 1024];
    let (status, reason, headers) = read_head(&mut *stream, &mut data, &mut || lap(Phase::Wait))?;

    let chunked = find(&headers, "transfer-encoding").is_some_and(|v| v.to_ascii_lowercase().contains("chunked"));
    let length = find(&headers, "content-length").and_then(|v| v.parse::<usize>().ok());
    let empty = status == 204 || status == 304 || request.method == "HEAD";
    let events = find(&headers, "content-type").is_some_and(|v| v.to_ascii_lowercase().starts_with("text/event-stream"));
    // 出错时的响应会正常结束，按普通响应读完
    if events && !empty && (200..300).contains(&status) {
        let feed = Feed { stream, socket, chunked, left: length, raw: data };
        return Ok((Response { status, reason, headers, body: vec![], timing }, Some(feed)));
    }
    if !empty && !chunked && length.is_some_and(|n| n > MAX_BODY) {
        return Err("响应超过 20 MB，已停止读取".into());
    }
    // 分块的边收边拆，已经拆好的不再重复解析；其余的直接收进 body
    let mut body = if chunked { Vec::new() } else { std::mem::take(&mut data) };
    loop {
        if empty {
            body.clear();
            break;
        }
        if chunked {
            if drain_chunks(&mut data, &mut body)? {
                break;
            }
        } else if let Some(length) = length
            && body.len() >= length
        {
            body.truncate(length);
            break;
        }
        if data.len() + body.len() > MAX_BODY {
            return Err("响应超过 20 MB，已停止读取".into());
        }
        match stream.read(&mut chunk) {
            Ok(n) if n > 0 => {
                let target = if chunked { &mut data } else { &mut body };
                target.extend_from_slice(&chunk[..n]);
            }
            // 没有声明长度时，断开就是结尾
            Ok(_) if !chunked && length.is_none() => break,
            Err(e) if e.kind() == ErrorKind::UnexpectedEof && !chunked && length.is_none() => break,
            Ok(_) => return Err("连接提前断开，响应不完整".into()),
            Err(e) => return Err(format!("读取响应失败：{}", explain(&e))),
        }
    }
    body.shrink_to_fit();
    lap(Phase::Download);
    Ok((Response { status, reason, headers, body, timing }, None))
}

#[cfg(test)]
fn send(request: &Request, tls: Arc<rustls::ClientConfig>) -> Result<Response, String> {
    open(request, tls).map(|(response, _)| response)
}

/// 读完响应头，跳过 1xx；多读到的正文留在 `data` 里。
fn read_head(stream: &mut dyn Stream, data: &mut Vec<u8>, first_byte: &mut dyn FnMut()) -> Result<Head, String> {
    let mut chunk = [0u8; 16 * 1024];
    let mut first = true;
    loop {
        if let Some(end) = data.windows(4).position(|w| w == b"\r\n\r\n") {
            let head = parse_head(&String::from_utf8_lossy(&data[..end]))?;
            data.drain(..end + 4);
            if (100..200).contains(&head.0) {
                continue;
            }
            return Ok(head);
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
            first_byte();
        }
        data.extend_from_slice(&chunk[..n]);
    }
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
    } else if let Some(rest) = url.strip_prefix("wss://") {
        (true, rest)
    } else if let Some(rest) = url.strip_prefix("http://").or_else(|| url.strip_prefix("ws://")) {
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

/// 补上默认值以后的全部请求头，发送和展示都用它。
fn full_headers(r: &Request, target: &Target, size: u64) -> Vec<(String, String)> {
    let Target { secure, host, port, .. } = target;
    let host = if host.contains(':') { format!("[{host}]") } else { host.to_string() };
    let host = if *port == if *secure { 443 } else { 80 } { host } else { format!("{host}:{port}") };
    let defaults = [("Host", host.as_str()), ("User-Agent", "Roundtrip/0.1"), ("Accept", "*/*"), ("Accept-Encoding", "identity"), ("Connection", "close")];
    let mut headers: Vec<_> = defaults.into_iter().filter(|(k, _)| find(&r.headers, k).is_none()).map(|(k, v)| (k.to_string(), v.to_string())).collect();
    headers.extend(r.headers.iter().cloned());
    if (size > 0 || matches!(r.method.as_str(), "POST" | "PUT" | "PATCH")) && find(&r.headers, "Content-Length").is_none() {
        headers.push(("Content-Length".into(), size.to_string()));
    }
    headers
}

fn request_line(r: &Request, target: &Target) -> String {
    format!("{} {} HTTP/1.1", r.method, target.path)
}

/// 用来展示的内容；文件只写名字和大小。
pub fn sent(r: &Request) -> Result<Sent, String> {
    let (secure, host, port, path) = split_url(&r.url)?;
    let target = Target { secure, host, port, path };
    let pieces = r.body.pieces();
    let mut body = String::new();
    for piece in &pieces {
        match piece {
            Piece::Text(text) => body += text,
            Piece::File(path) => body += &format!("<{}, {} B>", short_name(path), piece.size()?),
        }
    }
    Ok(Sent { line: request_line(r, &target), headers: full_headers(r, &target, total(&pieces)?), body })
}

/// 请求行和请求头。
fn encode(r: &Request, target: &Target, size: u64) -> Result<Vec<u8>, String> {
    let mut head = format!("{}\r\n", request_line(r, target));
    for (k, v) in full_headers(r, target, size) {
        // 防止换行混进请求头
        if k.is_empty() || !k.bytes().all(|b| b.is_ascii_graphic() && b != b':') || v.contains(['\r', '\n']) {
            return Err(format!("请求头 {k} 无效"));
        }
        head.push_str(&format!("{k}: {v}\r\n"));
    }
    head.push_str("\r\n");
    Ok(head.into_bytes())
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
#[cfg(test)]
fn decode_chunks(data: &[u8]) -> Result<Option<Vec<u8>>, String> {
    let (mut raw, mut out) = (data.to_vec(), vec![]);
    Ok(drain_chunks(&mut raw, &mut out)?.then_some(out))
}

// ---- 长连接：WebSocket 和 SSE ----

#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    Open,
    /// SSE 的事件名，WebSocket 为空；以及内容。
    In(String, String),
    Out(String),
    /// 断开原因，正常断开为空。
    Closed(String),
}

/// 丢掉它就会断开。
pub struct Live {
    stop: Arc<AtomicBool>,
    outbox: mpsc::Sender<String>,
}

impl Live {
    pub fn send(&self, text: String) {
        self.outbox.send(text).ok();
    }
}

impl Drop for Live {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

const POLL: Duration = Duration::from_millis(60);

/// 在单独的线程里保持连接，事件通过 `emit` 送出；`emit` 返回 false 表示没人要听了。
fn keep(mut emit: impl FnMut(Event) -> bool + Send + 'static, run: impl FnOnce(&AtomicBool, &mpsc::Receiver<String>, &mut dyn FnMut(Event) -> bool) -> Result<(), String> + Send + 'static) -> Live {
    let stop = Arc::new(AtomicBool::new(false));
    let (outbox, inbox) = mpsc::channel();
    let flag = stop.clone();
    std::thread::spawn(move || {
        let result = run(&flag, &inbox, &mut emit);
        emit(Event::Closed(result.err().unwrap_or_default()));
    });
    Live { stop, outbox }
}

/// 建立 WebSocket 连接。
pub fn live(request: Request, tls: Arc<rustls::ClientConfig>, emit: impl FnMut(Event) -> bool + Send + 'static) -> Live {
    keep(emit, move |stop, inbox, emit| run_ws(&request, tls, stop, inbox, emit))
}

/// 接着读一个已经打开的事件流。
pub fn follow(feed: Feed, emit: impl FnMut(Event) -> bool + Send + 'static) -> Live {
    keep(emit, move |stop, _, emit| feed.run(stop, emit))
}

fn idle(error: &std::io::Error) -> bool {
    matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted)
}

fn run_ws(request: &Request, tls: Arc<rustls::ClientConfig>, stop: &AtomicBool, inbox: &mpsc::Receiver<String>, emit: &mut dyn FnMut(Event) -> bool) -> Result<(), String> {
    use tungstenite::{
        Error, HandshakeError, Message,
        client::IntoClientRequest,
        http::{HeaderName, HeaderValue, Uri},
    };
    let (stream, socket, target) = connect(&request.url, tls, &mut |_| {})?;
    let scheme = if target.secure { "wss" } else { "ws" };
    let host = if target.host.contains(':') { format!("[{}]", target.host) } else { target.host };
    let uri: Uri = format!("{scheme}://{host}:{}{}", target.port, target.path).parse().map_err(|_| "地址无效")?;
    let mut handshake = uri.into_client_request().map_err(|e| e.to_string())?;
    for (k, v) in &request.headers {
        let bad = || format!("请求头 {k} 无效");
        handshake.headers_mut().insert(HeaderName::from_bytes(k.as_bytes()).map_err(|_| bad())?, HeaderValue::from_str(v).map_err(|_| bad())?);
    }
    let (mut ws, _) = tungstenite::client(handshake, stream).map_err(|e| match e {
        HandshakeError::Failure(Error::Http(r)) => format!("服务端拒绝了连接：{}", r.status()),
        HandshakeError::Failure(e) => format!("WebSocket 握手失败：{e}"),
        HandshakeError::Interrupted(_) => "WebSocket 握手超时".into(),
    })?;
    socket.set_read_timeout(Some(POLL)).map_err(|e| e.to_string())?;
    if !emit(Event::Open) {
        return Ok(());
    }
    loop {
        if stop.load(Ordering::Relaxed) {
            ws.close(None).ok();
            ws.flush().ok();
            return Ok(());
        }
        while let Ok(text) = inbox.try_recv() {
            ws.send(Message::text(text.clone())).map_err(|e| format!("发送失败：{e}"))?;
            emit(Event::Out(text));
        }
        let keep = match ws.read() {
            Ok(Message::Text(text)) => emit(Event::In(String::new(), text.to_string())),
            Ok(Message::Binary(data)) => emit(Event::In("binary".into(), format!("{} B", data.len()))),
            Ok(_) => true,
            Err(Error::Io(e)) if idle(&e) => true,
            Err(Error::ConnectionClosed | Error::AlreadyClosed) => return Ok(()),
            Err(e) => return Err(format!("连接中断：{e}")),
        };
        if !keep {
            return Ok(());
        }
    }
}

/// 已经收到响应头、还没读事件的连接；丢掉它就会断开。
pub struct Feed {
    stream: Box<dyn Stream>,
    socket: TcpStream,
    chunked: bool,
    /// 声明了长度时还剩多少没读。
    left: Option<usize>,
    raw: Vec<u8>,
}

impl Feed {
    fn run(self, stop: &AtomicBool, emit: &mut dyn FnMut(Event) -> bool) -> Result<(), String> {
        let Feed { mut stream, socket, chunked, mut left, mut raw } = self;
        socket.set_read_timeout(Some(POLL)).map_err(|e| e.to_string())?;
        if !emit(Event::Open) {
            return Ok(());
        }
        let mut events = Events::default();
        let mut chunk = [0u8; 16 * 1024];
        loop {
            let ended = if chunked {
                drain_chunks(&mut raw, &mut events.buffer)?
            } else {
                if let Some(left) = &mut left {
                    raw.truncate(*left);
                    *left -= raw.len();
                }
                events.buffer.append(&mut raw);
                left == Some(0)
            };
            while let Some((name, data)) = events.next() {
                if !emit(Event::In(name, data)) {
                    return Ok(());
                }
            }
            if raw.len() + events.buffer.len() > MAX_BODY {
                return Err("单个事件超过 20 MB，已断开".into());
            }
            if ended || stop.load(Ordering::Relaxed) {
                return Ok(());
            }
            match stream.read(&mut chunk) {
                Ok(0) => return Ok(()),
                Ok(n) => raw.extend_from_slice(&chunk[..n]),
                Err(e) if idle(&e) => {}
                Err(e) if e.kind() == ErrorKind::UnexpectedEof => return Ok(()),
                Err(e) => return Err(format!("连接中断：{}", explain(&e))),
            }
        }
    }
}

/// 把已经收全的分块移到 `out`；遇到结尾块返回 true。
fn drain_chunks(raw: &mut Vec<u8>, out: &mut Vec<u8>) -> Result<bool, String> {
    let mut at = 0;
    let mut ended = false;
    while let Some(end) = raw[at..].windows(2).position(|w| w == b"\r\n") {
        let size = std::str::from_utf8(&raw[at..at + end]).ok().and_then(|s| usize::from_str_radix(s.split(';').next()?.trim(), 16).ok());
        let size = size.filter(|s| *s <= MAX_BODY).ok_or("分块长度无效")?;
        let start = at + end + 2;
        if size == 0 {
            ended = true;
            break;
        }
        if raw.len() < start + size + 2 {
            break;
        }
        out.extend_from_slice(&raw[start..start + size]);
        at = start + size + 2;
    }
    raw.drain(..at);
    Ok(ended)
}

#[derive(Default)]
struct Events {
    buffer: Vec<u8>,
    name: String,
    data: Vec<String>,
}

impl Events {
    fn next(&mut self) -> Option<(String, String)> {
        while let Some(end) = self.buffer.iter().position(|b| *b == b'\n') {
            let line: Vec<u8> = self.buffer.drain(..=end).collect();
            let line = String::from_utf8_lossy(&line);
            let line = line.trim_end_matches(['\n', '\r']);
            if line.is_empty() {
                let name = std::mem::take(&mut self.name);
                let data = std::mem::take(&mut self.data);
                if !data.is_empty() {
                    return Some((name, data.join("\n")));
                }
                continue;
            }
            let (field, value) = line.split_once(':').unwrap_or((line, ""));
            let value = value.strip_prefix(' ').unwrap_or(value);
            match field {
                "event" => self.name = value.into(),
                "data" => self.data.push(value.into()),
                _ => {}
            }
        }
        None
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
        let auth = vec![("Authorization".to_string(), "Bearer demo".to_string())];
        let list = |headers| send(&Request { headers, ..get(format!("{base}/orders?status=brewing&limit=1")) }, tls_config()).unwrap();
        assert_eq!(list(vec![]).status, 401);
        let r = list(auth.clone());
        let v: serde_json::Value = serde_json::from_slice(&r.body).unwrap();
        assert_eq!((r.status, v["total"].as_u64(), v["data"].as_array().unwrap().len()), (200, Some(2), 1));
        let order = |body: &str| send(&Request { method: "POST".into(), url: format!("{base}/orders"), body: body.into(), headers: auth.clone() }, tls_config()).unwrap().status;
        assert_eq!((order(r#"{"items":[{"menuId":1,"qty":2}]}"#), order(r#"{"items":[]}"#), order("{")), (201, 422, 400));
        let del = Request { method: "DELETE".into(), url: format!("{base}/orders/ord_1040"), headers: auth.clone(), ..Default::default() };
        assert_eq!(send(&del, tls_config()).unwrap().status, 204);
        assert!(send(&get("http://127.0.0.1:1/".into()), tls_config()).is_err());
    }

    fn listen(path: &str, websocket: bool, act: impl Fn(&Live, &Event) + Send + 'static) -> Vec<Event> {
        let base = crate::demo::start();
        let (tx, rx) = mpsc::channel();
        let (request, emit) = (get(format!("{base}{path}")), move |e| tx.send(e).is_ok());
        let live = if websocket { live(request, tls_config(), emit) } else { follow(open(&request, tls_config()).unwrap().1.expect("应该是事件流"), emit) };
        let mut out = vec![];
        while let Ok(event) = rx.recv_timeout(Duration::from_secs(8)) {
            act(&live, &event);
            let closed = matches!(event, Event::Closed(_));
            out.push(event);
            if closed || out.len() >= 4 {
                break;
            }
        }
        out
    }

    #[test]
    fn websocket() {
        let events = listen("/orders/live", true, |live, e| {
            if *e == Event::Open {
                live.send("{\"type\":\"ping\"}".into());
            }
        });
        assert_eq!(events[0], Event::Open);
        assert!(events.contains(&Event::Out("{\"type\":\"ping\"}".into())), "{events:?}");
        assert!(events.iter().any(|e| matches!(e, Event::In(_, t) if t.contains("pong"))), "{events:?}");
        assert!(matches!(&listen("/menu", true, |_, _| {})[0], Event::Closed(why) if why.contains("200")));
    }

    #[test]
    fn server_sent_events() {
        let events = listen("/kitchen/events", false, |_, _| {});
        assert!(events[0] == Event::Open && matches!(&events[1], Event::In(name, data) if name == "grind" && data.contains("ord_1042")), "{events:?}");
        assert!(open(&get(format!("{}/menu", crate::demo::start())), tls_config()).unwrap().1.is_none());
    }

    #[test]
    fn event_parsing() {
        let mut e = Events { buffer: b": hi\r\ndata: a\r\ndata:b\r\n\r\nevent: x\n\ndata: c\n".to_vec(), ..Default::default() };
        assert_eq!(e.next(), Some((String::new(), "a\nb".into())));
        assert_eq!(e.next(), None);
        let (mut raw, mut out) = (b"3\r\nabc\r\n2\r\nd".to_vec(), vec![]);
        assert!(!drain_chunks(&mut raw, &mut out).unwrap() && out == b"abc" && raw == b"2\r\nd");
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
        #[allow(deprecated)]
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
