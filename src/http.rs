//! 一个小型 HTTP/1.1 客户端：分段记录每一步耗时，给“耗时”用。
//! 在后台线程调用；连接会留着复用，支持 gzip、deflate 和 br 压缩、代理和重定向；不支持 HTTP/2。

use crate::{
    body::{Content, MAX_BODY, Sink, TOO_LARGE},
    cookies,
    net::{Net, Proxy},
    sse::RawSse,
};
use brotli_decompressor::DecompressorWriter;
use flate2::write::{MultiGzDecoder, ZlibDecoder};
use serde::{Deserialize, Serialize};
use std::{
    borrow::Cow,
    io::{ErrorKind, Read, Write},
    net::{IpAddr, Shutdown, TcpStream, ToSocketAddrs},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc,
    },
    time::{Duration, Instant, SystemTime},
};

/// 单个事件的上限，也是一个接口最多留住的消息总量。
pub const MAX_EVENTS: usize = 20 * 1024 * 1024;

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
    pub fn pieces(&self) -> Vec<Piece> {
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
#[derive(Clone, Serialize, Deserialize)]
pub struct Sent {
    pub line: String,
    pub headers: Vec<(String, String)>,
    pub body: String,
}

#[derive(Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum Phase {
    /// 前面几次重定向一共用掉的时间。
    Redirect,
    /// 复用的旧连接已经失效，换新连接重发之前白等的时间。
    Retry,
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
    pub body: Content,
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

/// 只信任内置的签发机构，测试用；正式的设置见 `net::tls`。
#[cfg(test)]
pub fn tls_config() -> Arc<rustls::ClientConfig> {
    let roots = rustls::RootCertStore { roots: webpki_roots::TLS_SERVER_ROOTS.to_vec() };
    #[allow(deprecated)] // 后量子算法要换成体积大得多的 aws-lc
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let builder = rustls::ClientConfig::builder_with_provider(provider).with_safe_default_protocol_versions().expect("内置 TLS 版本可用");
    Arc::new(builder.with_root_certificates(roots).with_no_client_auth())
}

#[derive(Clone)]
struct Target {
    secure: bool,
    host: String,
    port: u16,
    path: String,
    proxy: Option<Proxy>,
}

impl Target {
    fn new(url: &str, net: &Net) -> Result<Self, String> {
        let (secure, host, port, path) = split_url(url)?;
        let proxy = net.route.proxy(secure, &host);
        Ok(Self { secure, host, port, path, proxy })
    }

    /// 主机和端口；默认端口不写，IPv6 加方括号。
    fn authority(&self) -> String {
        let host = if self.host.contains(':') { format!("[{}]", self.host) } else { self.host.clone() };
        if self.port == if self.secure { 443 } else { 80 } { host } else { format!("{host}:{}", self.port) }
    }

    /// 明文请求经过 HTTP 代理时不建隧道，由代理转发。
    fn relay(&self) -> Option<&Proxy> {
        self.proxy.as_ref().filter(|p| !p.socks && !self.secure)
    }
}

const CONNECT: Duration = Duration::from_secs(10);

/// 建立连接；每完成一个阶段调用一次 `lap`。`tunnel` 表示就算是明文也要在代理里建隧道。
/// 另外返回底层套接字，用来改超时和取消。
fn connect(target: &Target, net: &Net, tunnel: bool, lap: &mut dyn FnMut(Phase)) -> Result<(Box<dyn Stream>, TcpStream), String> {
    let (host, port) = match &target.proxy {
        Some(proxy) => (&proxy.host, proxy.port),
        None => (&target.host, target.port),
    };
    let addresses: Vec<_> = (host.as_str(), port).to_socket_addrs().map_err(|_| format!("找不到主机 {host}"))?.collect();
    lap(Phase::Dns);

    let mut last = None;
    let patience = net.timeout.map_or(CONNECT, |t| t.min(CONNECT));
    let mut socket = addresses
        .iter()
        .find_map(|address| TcpStream::connect_timeout(address, patience).map_err(|e| last = Some(e)).ok())
        .ok_or_else(|| match last {
            Some(error) if target.proxy.is_some() => format!("连不上代理 {host}:{port}（{}）", explain(&error)),
            Some(error) => format!("连不上 {host}:{port}（{}）", explain(&error)),
            None => format!("{host} 没有可用的地址"),
        })?;
    let setup = |e: std::io::Error| format!("网络设置失败：{e}");
    socket.set_read_timeout(net.timeout).map_err(setup)?;
    socket.set_write_timeout(net.timeout).map_err(setup)?;
    socket.set_nodelay(true).map_err(setup)?;
    let handle = socket.try_clone().map_err(setup)?;
    if let Some(proxy) = target.proxy.as_ref().filter(|_| tunnel || target.relay().is_none()) {
        if proxy.socks { through_socks(&mut socket, proxy, target)? } else { through_http(&mut socket, proxy, target)? }
    }
    lap(Phase::Tcp);

    let stream: Box<dyn Stream> = if target.secure {
        let name = rustls::pki_types::ServerName::try_from(target.host.clone()).map_err(|_| format!("主机名无效：{}", target.host))?;
        let connection = rustls::ClientConnection::new(net.tls.clone(), name).map_err(|e| e.to_string())?;
        let mut stream = rustls::StreamOwned::new(connection, socket);
        while stream.conn.is_handshaking() {
            stream.conn.complete_io(&mut stream.sock).map_err(|e| refused(&e, &target.host))?;
        }
        lap(Phase::Tls);
        Box::new(stream)
    } else {
        Box::new(socket)
    };
    Ok((stream, handle))
}

/// TLS 没握成手的原因；证书的问题说清楚是哪一种。
fn refused(error: &std::io::Error, host: &str) -> String {
    use rustls::{CertificateError as Bad, Error};
    match error.get_ref().and_then(|e| e.downcast_ref::<Error>()) {
        Some(Error::InvalidCertificate(why)) => match why {
            Bad::UnknownIssuer => "TLS 证书不受信任：不认识签发它的机构".into(),
            Bad::Expired | Bad::ExpiredContext { .. } => "TLS 证书已经过期".into(),
            Bad::NotValidForName | Bad::NotValidForNameContext { .. } => format!("TLS 证书不是发给 {host} 的"),
            other => format!("TLS 证书有问题：{other}"),
        },
        _ => format!("TLS 握手失败：{}", explain(error)),
    }
}

fn basic(proxy: &Proxy) -> String {
    use base64::Engine as _;
    format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("{}:{}", proxy.user, proxy.password)))
}

/// 让 HTTP 代理接通到目标主机的隧道。
fn through_http(socket: &mut TcpStream, proxy: &Proxy, target: &Target) -> Result<(), String> {
    let failed = |e: std::io::Error| format!("代理没有响应：{}", explain(&e));
    let host = if target.host.contains(':') { format!("[{}]", target.host) } else { target.host.clone() };
    let mut head = format!("CONNECT {host}:{0} HTTP/1.1\r\nHost: {host}:{0}\r\n", target.port);
    if !proxy.user.is_empty() {
        head += &format!("Proxy-Authorization: {}\r\n", basic(proxy));
    }
    socket.write_all((head + "\r\n").as_bytes()).map_err(failed)?;
    // 一个字节一个字节地读，免得把隧道里的内容也读走
    let (mut reply, mut byte) = (vec![], [0u8]);
    while !reply.ends_with(b"\r\n\r\n") {
        if reply.len() > 16 * 1024 || socket.read(&mut byte).map_err(failed)? == 0 {
            return Err("代理没有接通就断开了".into());
        }
        reply.push(byte[0]);
    }
    match parse_head(&String::from_utf8_lossy(&reply))?.0 {
        200..300 => Ok(()),
        407 => Err("代理要求用户名和密码，或者填的不对".into()),
        status => Err(format!("代理拒绝了连接：{status}")),
    }
}

/// SOCKS5；域名交给代理去查。
fn through_socks(socket: &mut TcpStream, proxy: &Proxy, target: &Target) -> Result<(), String> {
    let failed = |e: std::io::Error| format!("代理没有响应：{}", explain(&e));
    let login = !proxy.user.is_empty();
    socket.write_all(if login { &[5, 2, 0, 2] } else { &[5, 1, 0] }).map_err(failed)?;
    let mut two = [0u8; 2];
    socket.read_exact(&mut two).map_err(failed)?;
    let long = || "代理的用户名、密码或主机名太长".to_string();
    match two {
        [5, 0] => {}
        [5, 2] if login => {
            let mut out = vec![1];
            for text in [&proxy.user, &proxy.password] {
                out.push(u8::try_from(text.len()).map_err(|_| long())?);
                out.extend_from_slice(text.as_bytes());
            }
            socket.write_all(&out).map_err(failed)?;
            socket.read_exact(&mut two).map_err(failed)?;
            if two[1] != 0 {
                return Err("代理要求用户名和密码，或者填的不对".into());
            }
        }
        [5, _] => return Err("代理要求用户名和密码，或者填的不对".into()),
        _ => return Err("对方不是 SOCKS5 代理".into()),
    }
    let mut out = vec![5, 1, 0];
    match target.host.parse() {
        Ok(IpAddr::V4(ip)) => {
            out.push(1);
            out.extend(ip.octets());
        }
        Ok(IpAddr::V6(ip)) => {
            out.push(4);
            out.extend(ip.octets());
        }
        Err(_) => {
            out.extend([3, u8::try_from(target.host.len()).map_err(|_| long())?]);
            out.extend_from_slice(target.host.as_bytes());
        }
    }
    out.extend(target.port.to_be_bytes());
    socket.write_all(&out).map_err(failed)?;
    let mut head = [0u8; 4];
    socket.read_exact(&mut head).map_err(failed)?;
    if head[1] != 0 {
        return Err(format!("代理拒绝了连接：{}", head[1]));
    }
    // 后面跟着代理自己的地址，用不到，读掉就行
    let rest = match head[3] {
        1 => 4,
        4 => 16,
        _ => {
            let mut len = [0u8];
            socket.read_exact(&mut len).map_err(failed)?;
            len[0] as usize
        }
    };
    socket.read_exact(&mut vec![0; rest + 2]).map_err(failed)
}

/// 用来中途取消：不管正停在哪一步，直接断开连接。
#[derive(Default)]
pub struct Stop {
    flag: AtomicBool,
    socket: Mutex<Option<TcpStream>>,
    /// 已经收到多少正文，下载时显示进度用。
    pub received: AtomicU64,
}

impl Stop {
    pub fn cancel(&self) {
        self.flag.store(true, Ordering::Relaxed);
        if let Some(socket) = self.hold().take() {
            socket.shutdown(Shutdown::Both).ok();
        }
    }

    fn hold(&self) -> std::sync::MutexGuard<'_, Option<TcpStream>> {
        self.socket.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn check(&self) -> Result<(), String> {
        if self.flag.load(Ordering::Relaxed) { Err("已取消".into()) } else { Ok(()) }
    }

    fn watch(&self, socket: &TcpStream) -> Result<(), String> {
        *self.hold() = socket.try_clone().ok();
        self.check()
    }

    /// 连接要留给别处用了，之后取消不能再动它。
    fn release(&self) {
        *self.hold() = None;
    }
}

// ---- 复用连接 ----

/// 上一个请求用完、还没断开的连接。
struct Spare {
    tls: Arc<rustls::ClientConfig>,
    target: Target,
    stream: Box<dyn Stream>,
    socket: TcpStream,
    /// 用系统时间，电脑睡眠的时候也算在内。
    since: SystemTime,
}

static SPARES: Mutex<Vec<Spare>> = Mutex::new(Vec::new());
const MAX_SPARES: usize = 8;
/// 闲置太久的多半已经被对方或中间的路由器断开。
const MAX_IDLE: Duration = Duration::from_secs(30);

/// 找一个连着同一台服务器、现在还能用的连接。
fn take_spare(target: &Target, tls: &Arc<rustls::ClientConfig>) -> Option<(Box<dyn Stream>, TcpStream)> {
    let mut spares = SPARES.lock().unwrap_or_else(PoisonError::into_inner);
    spares.retain(|s| s.since.elapsed().is_ok_and(|d| d < MAX_IDLE));
    let same = |s: &Spare| (s.target.secure, s.target.port, &s.target.host) == (target.secure, target.port, &target.host) && s.target.proxy == target.proxy && Arc::ptr_eq(&s.tls, tls);
    while let Some(at) = spares.iter().rposition(same) {
        let Spare { stream, socket, .. } = spares.remove(at);
        // 闲着的连接应该没有东西可读；读到断开或多余的内容，就不能再用了
        let quiet = socket.set_nonblocking(true).is_ok() && socket.peek(&mut [0]).is_err_and(|e| e.kind() == ErrorKind::WouldBlock);
        if socket.set_nonblocking(false).is_ok() && quiet {
            return Some((stream, socket));
        }
    }
    None
}

fn keep_spare(spare: Spare) {
    let mut spares = SPARES.lock().unwrap_or_else(PoisonError::into_inner);
    if spares.len() >= MAX_SPARES {
        spares.remove(0);
    }
    spares.push(spare);
}

fn closes(headers: &[(String, String)]) -> bool {
    find(headers, "connection").is_some_and(|v| v.to_ascii_lowercase().contains("close"))
}

// ---- 读正文 ----

/// 按响应头里的压缩方式解压；没压缩或不认识的原样写过去。
enum Decoder<W: Write> {
    Plain(W),
    Gzip(MultiGzDecoder<W>),
    Deflate(ZlibDecoder<W>),
    Brotli(Box<DecompressorWriter<W>>),
}

impl<W: Write> Decoder<W> {
    fn new(headers: &[(String, String)], out: W) -> Self {
        match find(headers, "content-encoding").unwrap_or_default().trim().to_ascii_lowercase().as_str() {
            "gzip" | "x-gzip" => Self::Gzip(MultiGzDecoder::new(out)),
            "deflate" => Self::Deflate(ZlibDecoder::new(out)),
            "br" => Self::Brotli(Box::new(DecompressorWriter::new(out, 16 * 1024))),
            _ => Self::Plain(out),
        }
    }

    /// 把 `data` 解压出来的内容全部写到底，不留在中间。
    fn feed(&mut self, data: &[u8]) -> Result<(), String> {
        let out: &mut dyn Write = match self {
            Self::Plain(w) => w,
            Self::Gzip(w) => w,
            Self::Deflate(w) => w,
            Self::Brotli(w) => w,
        };
        out.write_all(data).and_then(|()| out.flush()).map_err(undecoded)
    }

    fn out(&mut self) -> &mut W {
        match self {
            Self::Plain(w) => w,
            Self::Gzip(w) => w.get_mut(),
            Self::Deflate(w) => w.get_mut(),
            Self::Brotli(w) => w.get_mut(),
        }
    }

    fn finish(self) -> Result<W, String> {
        match self {
            Self::Plain(w) => Ok(w),
            Self::Gzip(w) => w.finish().map_err(undecoded),
            Self::Deflate(w) => w.finish().map_err(undecoded),
            Self::Brotli(w) => w.into_inner().map_err(|_| undecoded(ErrorKind::UnexpectedEof.into())),
        }
    }
}

/// `Sink` 自己的报错直接给用户看，其余的都是压缩数据有问题。
fn undecoded(error: std::io::Error) -> String {
    if error.kind() == ErrorKind::Other { error.to_string() } else { format!("解压响应失败：{error}") }
}

/// 从连接上读到的内容里拆出正文：分块、定长，或者一直读到断开；边拆边解压。
struct Payload<W: Write> {
    chunked: bool,
    /// 声明了长度时还剩多少没读。
    left: Option<usize>,
    raw: Vec<u8>,
    decoder: Decoder<W>,
    /// 有没有收到过正文；空的正文不能拿去解压。
    started: bool,
}

impl<W: Write> Payload<W> {
    fn new(headers: &[(String, String)], raw: Vec<u8>, out: W) -> Self {
        let chunked = find(headers, "transfer-encoding").is_some_and(|v| v.to_ascii_lowercase().contains("chunked"));
        let left = find(headers, "content-length").and_then(|v| v.parse().ok()).filter(|_| !chunked);
        Self { chunked, left, raw, decoder: Decoder::new(headers, out), started: false }
    }

    /// 处理已经收到的内容，正文到头了返回 true。
    fn advance(&mut self) -> Result<bool, String> {
        let mut plain = vec![];
        let ended = if self.chunked {
            drain_chunks(&mut self.raw, &mut plain)?
        } else if let Some(left) = &mut self.left {
            let extra = self.raw.split_off(self.raw.len().min(*left));
            plain = std::mem::replace(&mut self.raw, extra);
            *left -= plain.len();
            *left == 0
        } else {
            std::mem::swap(&mut plain, &mut self.raw);
            false
        };
        if !plain.is_empty() {
            self.started = true;
            self.decoder.feed(&plain)?;
        }
        Ok(ended)
    }

    /// 没有声明长度时，断开就是结尾。
    fn until_close(&self) -> bool {
        !self.chunked && self.left.is_none()
    }
}

#[cfg(test)]
fn open(request: &Request, tls: Arc<rustls::ClientConfig>) -> Result<(Response, Option<Feed>), String> {
    exchange(request, &tls.into(), &Stop::default()).map(|reply| (reply.response, reply.feed))
}

/// 一次重定向：在哪里、返回什么、用了多久。
#[derive(Clone, Serialize, Deserialize)]
pub struct Hop {
    pub status: u16,
    pub method: String,
    pub url: String,
    pub time: Duration,
}

/// 最后得到的响应，以及中间经过的地方。
pub struct Reply {
    pub response: Response,
    /// 响应是事件流时，接着读它的连接。
    pub feed: Option<Feed>,
    /// 最后一次实际发出的内容。
    pub sent: Sent,
    pub hops: Vec<Hop>,
}

const MAX_HOPS: usize = 10;

/// 发送并读完响应，按设置跟随重定向；`stop` 取消后就断开。
/// 响应是事件流时不等它结束：先返回没有正文的响应，事件由 `Feed` 接着读。
pub fn exchange(request: &Request, net: &Net, stop: &Stop) -> Result<Reply, String> {
    let mut hops: Vec<Hop> = vec![];
    let mut request = Cow::Borrowed(request);
    loop {
        let (mut response, feed, sent) = once(&request, net, stop).map_err(|e| if hops.is_empty() { e } else { format!("重定向到 {} 时出错：{e}", request.url) })?;
        let Some(next) = net.follow.then(|| redirect(&request, &response)).flatten() else {
            if !hops.is_empty() {
                response.timing.insert(0, (Phase::Redirect, hops.iter().map(|h| h.time).sum()));
            }
            return Ok(Reply { response, feed, sent, hops });
        };
        if hops.len() == MAX_HOPS {
            return Err("重定向超过 10 次，已停止".into());
        }
        hops.push(Hop { status: response.status, method: request.method.clone(), url: request.url.clone(), time: response.total() });
        request = Cow::Owned(next);
    }
}

/// 响应要求换个地址时，下一次该怎么发；规则和浏览器一样。
fn redirect(request: &Request, response: &Response) -> Option<Request> {
    let status = response.status;
    if !matches!(status, 301 | 302 | 303 | 307 | 308) {
        return None;
    }
    let from = url::Url::parse(&request.url).ok()?;
    let mut to = from.join(response.header("location")?).ok()?;
    if !matches!(to.scheme(), "http" | "https") {
        return None;
    }
    to.set_username("").ok();
    to.set_password(None).ok();
    let mut next = Request { url: to.to_string(), ..request.clone() };
    if status == 303 && request.method != "HEAD" || matches!(status, 301 | 302) && request.method == "POST" {
        (next.method, next.body) = ("GET".into(), Body::default());
        next.headers.retain(|(k, _)| {
            let k = k.to_ascii_lowercase();
            !k.starts_with("content-") && k != "transfer-encoding"
        });
    }
    if to.origin() != from.origin() {
        // 换了网站，登录信息不能跟过去
        next.headers.retain(|(k, _)| !["host", "cookie", "authorization"].contains(&k.to_ascii_lowercase().as_str()) && !crate::model::is_secret(k));
    }
    Some(next)
}

/// 不管重定向，只发一次；带上 Cookie，也收下响应里的 Cookie。
fn once(request: &Request, net: &Net, stop: &Stop) -> Result<(Response, Option<Feed>, Sent), String> {
    let target = Target::new(&request.url, net)?;
    let request = &*with_cookies(request, net, &target);
    let sent = sent(request, &target)?;
    let (mut stale, start) = (false, Instant::now());
    let mut result = attempt(request, &target, net, stop, true, &mut stale);
    // 复用的连接可能刚好被对方断开。一个字节都没收到、重发也没有副作用的，换个新连接再试；等到超时的不算
    let waited = net.timeout.is_some_and(|limit| start.elapsed() >= limit);
    let mut lost = None;
    if stale && !waited && result.is_err() && matches!(request.method.as_str(), "GET" | "HEAD" | "OPTIONS" | "PUT" | "DELETE") {
        stop.check()?;
        lost = Some(start.elapsed());
        result = attempt(request, &target, net, stop, false, &mut stale);
    }
    let (mut response, feed) = result?;
    if let Some(lost) = lost {
        response.timing.insert(0, (Phase::Retry, lost));
    }
    keep_cookies(net, &target, response.headers.iter().filter(|(k, _)| k.eq_ignore_ascii_case("set-cookie")).map(|(_, v)| v.as_str()));
    Ok((response, feed, sent))
}

fn with_cookies<'a>(request: &'a Request, net: &Net, target: &Target) -> Cow<'a, Request> {
    let own = find(&request.headers, "cookie").unwrap_or_default();
    let line = net.jar.as_ref().and_then(|jar| cookies::lock(jar).header(target.secure, &target.host, &target.path, own));
    let Some(line) = line else { return Cow::Borrowed(request) };
    let mut request = request.clone();
    request.headers.retain(|(k, _)| !k.eq_ignore_ascii_case("cookie"));
    request.headers.push(("Cookie".into(), line));
    Cow::Owned(request)
}

fn keep_cookies<'a>(net: &Net, target: &Target, lines: impl Iterator<Item = &'a str>) {
    let Some(jar) = &net.jar else { return };
    let mut jar = cookies::lock(jar);
    if jar.take(&target.host, &target.path, lines) {
        // 存不下也不影响这次请求，内存里还有
        jar.save().ok();
    }
}

/// `stale` 表示用的是旧连接，而且还没收到任何回应。
fn attempt(request: &Request, target: &Target, net: &Net, stop: &Stop, reuse: bool, stale: &mut bool) -> Result<(Response, Option<Feed>), String> {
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
    let spare = if reuse { take_spare(target, &net.tls) } else { None };
    *stale = spare.is_some();
    let (mut stream, socket) = match spare {
        Some((stream, socket)) => {
            // 上一个请求的超时可能不一样
            socket.set_read_timeout(net.timeout).and_then(|()| socket.set_write_timeout(net.timeout)).map_err(|e| format!("网络设置失败：{e}"))?;
            (stream, socket)
        }
        None => connect(target, net, false, &mut lap)?,
    };
    stop.watch(&socket)?;
    let failed = |e: std::io::Error| format!("发送失败：{}", explain(&e));
    let mut out = encode(request, target, size)?;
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
    let (status, reason, headers, persistent) = read_head(&mut *stream, &mut data, &mut || {
        *stale = false;
        lap(Phase::Wait)
    })?;

    let empty = status == 204 || status == 304 || request.method == "HEAD";
    let events = find(&headers, "content-type").is_some_and(|v| v.to_ascii_lowercase().starts_with("text/event-stream"));
    // 出错时的响应会正常结束，按普通响应读完
    if events && !empty && (200..300).contains(&status) {
        stop.release();
        let feed = Feed { stream, socket, raw: RawSse::default(), payload: Payload::new(&headers, data, vec![]) };
        return Ok((Response { status, reason, headers, body: Content::default(), timing }, Some(feed)));
    }
    // 拆好的内容马上解压、存走，这里只留还没拆的
    let mut payload = Payload::new(&headers, data, Sink::default());
    if !empty && payload.left.is_some_and(|n| n > MAX_BODY) {
        return Err(TOO_LARGE.into());
    }
    while !empty && !payload.advance()? {
        stop.check()?;
        if payload.raw.len() > 1024 * 1024 {
            return Err("分块长度无效".into());
        }
        match stream.read(&mut chunk) {
            Ok(n) if n > 0 => {
                stop.received.fetch_add(n as u64, Ordering::Relaxed);
                payload.raw.extend_from_slice(&chunk[..n]);
            }
            Ok(_) if payload.until_close() => break,
            Err(e) if e.kind() == ErrorKind::UnexpectedEof && payload.until_close() => break,
            Ok(_) => return Err("连接提前断开，响应不完整".into()),
            Err(e) => return Err(format!("读取响应失败：{}", explain(&e))),
        }
    }
    // 正文刚好读完、双方都没说要断开，连接就留给下一个请求
    let clean = if empty || !payload.chunked { payload.raw.is_empty() } else { payload.raw == b"0\r\n\r\n" };
    if clean && persistent && (empty || !payload.until_close()) && !closes(&headers) && !closes(&request.headers) {
        stop.release();
        keep_spare(Spare { tls: net.tls.clone(), target: target.clone(), stream, socket, since: SystemTime::now() });
    }
    let body = if payload.started { payload.decoder.finish()?.finish().map_err(|e| e.to_string())? } else { Content::default() };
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
    let host = target.authority();
    let defaults = [("Host", host.as_str()), ("User-Agent", "Roundtrip/0.1"), ("Accept", "*/*"), ("Accept-Encoding", "gzip, deflate, br")];
    let mut headers: Vec<_> = defaults.into_iter().filter(|(k, _)| find(&r.headers, k).is_none()).map(|(k, v)| (k.to_string(), v.to_string())).collect();
    headers.extend(r.headers.iter().cloned());
    if (size > 0 || matches!(r.method.as_str(), "POST" | "PUT" | "PATCH")) && find(&r.headers, "Content-Length").is_none() {
        headers.push(("Content-Length".into(), size.to_string()));
    }
    headers
}

fn request_line(r: &Request, target: &Target) -> String {
    let origin = if target.relay().is_some() { format!("http://{}", target.authority()) } else { String::new() };
    format!("{} {origin}{} HTTP/1.1", r.method, target.path)
}

/// 用来展示的内容；文件只写名字和大小。
fn sent(r: &Request, target: &Target) -> Result<Sent, String> {
    let pieces = r.body.pieces();
    let mut body = String::new();
    for piece in &pieces {
        match piece {
            Piece::Text(text) => body += text,
            Piece::File(path) => body += &format!("<{}, {} B>", short_name(path), piece.size()?),
        }
    }
    Ok(Sent { line: request_line(r, target), headers: full_headers(r, target, total(&pieces)?), body })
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
    if let Some(proxy) = target.relay().filter(|p| !p.user.is_empty()) {
        head.push_str(&format!("Proxy-Authorization: {}\r\n", basic(proxy)));
    }
    head.push_str("\r\n");
    Ok(head.into_bytes())
}

/// 状态码、原因、响应头，以及用完能不能留着连接。
type Head = (u16, String, Vec<(String, String)>, bool);

fn parse_head(head: &str) -> Result<Head, String> {
    let mut lines = head.split("\r\n");
    let mut first = lines.next().unwrap_or_default().splitn(3, ' ');
    let version = first.next().unwrap_or_default();
    let status = first.next().and_then(|s| s.parse().ok());
    let (true, Some(status)) = (version.starts_with("HTTP/"), status) else {
        return Err("对方返回的不是 HTTP 响应".into());
    };
    let headers = lines.filter_map(|l| l.split_once(':')).map(|(k, v)| (k.trim().to_string(), v.trim().to_string())).collect();
    Ok((status, first.next().unwrap_or_default().to_string(), headers, version == "HTTP/1.1"))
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

impl Event {
    /// 内容占多少字节。
    pub fn size(&self) -> usize {
        match self {
            Self::Open => 0,
            Self::In(name, text) => name.len() + text.len(),
            Self::Out(text) | Self::Closed(text) => text.len(),
        }
    }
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
pub fn live(request: Request, net: impl Into<Net>, emit: impl FnMut(Event) -> bool + Send + 'static) -> Live {
    let net = net.into();
    keep(emit, move |stop, inbox, emit| run_ws(&request, &net, stop, inbox, emit))
}

/// 连接之前先准备好 Authorization，比如去换一个新的令牌；这一步也在后台线程里做。
pub fn live_with(mut request: Request, net: Net, ready: impl FnOnce(&Net) -> Result<String, String> + Send + 'static, emit: impl FnMut(Event) -> bool + Send + 'static) -> Live {
    keep(emit, move |stop, inbox, emit| {
        request.headers.push(("Authorization".into(), ready(&net)?));
        if stop.load(Ordering::Relaxed) {
            return Ok(());
        }
        run_ws(&request, &net, stop, inbox, emit)
    })
}

/// 接着读一个已经打开的事件流。
pub fn follow(feed: Feed, emit: impl FnMut(Event) -> bool + Send + 'static) -> Live {
    keep(emit, move |stop, _, emit| feed.run(stop, emit))
}

fn idle(error: &std::io::Error) -> bool {
    matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted)
}

fn run_ws(request: &Request, net: &Net, stop: &AtomicBool, inbox: &mpsc::Receiver<String>, emit: &mut dyn FnMut(Event) -> bool) -> Result<(), String> {
    use tungstenite::{
        Error, HandshakeError, Message,
        client::IntoClientRequest,
        http::{HeaderName, HeaderValue, Uri},
    };
    let target = Target::new(&request.url, net)?;
    let request = &*with_cookies(request, net, &target);
    let (stream, socket) = connect(&target, net, true, &mut |_| {})?;
    let scheme = if target.secure { "wss" } else { "ws" };
    let host = if target.host.contains(':') { format!("[{}]", target.host) } else { target.host.clone() };
    let uri: Uri = format!("{scheme}://{host}:{}{}", target.port, target.path).parse().map_err(|_| "地址无效")?;
    let mut handshake = uri.into_client_request().map_err(|e| e.to_string())?;
    for (k, v) in &request.headers {
        let bad = || format!("请求头 {k} 无效");
        handshake.headers_mut().insert(HeaderName::from_bytes(k.as_bytes()).map_err(|_| bad())?, HeaderValue::from_str(v).map_err(|_| bad())?);
    }
    let (mut ws, answer) = tungstenite::client(handshake, stream).map_err(|e| match e {
        HandshakeError::Failure(Error::Http(r)) => format!("服务端拒绝了连接：{}", r.status()),
        HandshakeError::Failure(e) => format!("WebSocket 握手失败：{e}"),
        HandshakeError::Interrupted(_) => "WebSocket 握手超时".into(),
    })?;
    keep_cookies(net, &target, answer.headers().get_all("set-cookie").iter().filter_map(|v| v.to_str().ok()));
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
    pub raw: RawSse,
    stream: Box<dyn Stream>,
    socket: TcpStream,
    payload: Payload<Vec<u8>>,
}

impl Feed {
    fn run(self, stop: &AtomicBool, emit: &mut dyn FnMut(Event) -> bool) -> Result<(), String> {
        let Feed { mut stream, socket, mut payload, raw } = self;
        socket.set_read_timeout(Some(POLL)).map_err(|e| e.to_string())?;
        if !emit(Event::Open) {
            return Ok(());
        }
        let mut events = Events::default();
        let mut chunk = [0u8; 16 * 1024];
        loop {
            let ended = payload.advance()?;
            let decoded = payload.decoder.out();
            raw.append(decoded).map_err(|e| format!("写临时文件失败：{e}"))?;
            events.buffer.append(decoded);
            while let Some((name, data)) = events.next() {
                if !emit(Event::In(name, data)) {
                    return Ok(());
                }
            }
            if payload.raw.len() + events.buffer.len() > MAX_EVENTS {
                return Err("单个事件超过 20 MB，已断开".into());
            }
            if ended || stop.load(Ordering::Relaxed) {
                return Ok(());
            }
            match stream.read(&mut chunk) {
                Ok(0) => return Ok(()),
                Ok(n) => payload.raw.extend_from_slice(&chunk[..n]),
                Err(e) if idle(&e) => {}
                Err(e) if e.kind() == ErrorKind::UnexpectedEof => return Ok(()),
                Err(e) => return Err(format!("连接中断：{}", explain(&e))),
            }
        }
    }
}

/// 分块没收全时，攒到这么多就先移走。
const PART: usize = 64 * 1024;

/// 把已经收全的分块移到 `out`；遇到结尾块返回 true。很大的分块不等它收全，先移走一部分。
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
        let ready = raw.len() - start;
        if ready < size + 2 {
            // 剩下的改写成一个小一些的分块，下次接着拆；至少留一个字节，不然会变成结尾块
            let part = ready.min(size - 1);
            if part >= PART {
                out.extend_from_slice(&raw[start..start + part]);
                let rest = format!("{:x}\r\n", size - part);
                raw.splice(..start + part, rest.into_bytes());
                return Ok(false);
            }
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
