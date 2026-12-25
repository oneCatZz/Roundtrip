//! 一次发送用到的网络设置：代理、信任哪些证书、超时、重定向和 Cookie。

use crate::{cookies, import::percent};
use rustls::{
    ClientConfig, DigitallySignedStruct, RootCertStore, SignatureScheme,
    client::{
        WebPkiServerVerifier,
        danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    },
    crypto::CryptoProvider,
    pki_types::{CertificateDer, ServerName, UnixTime, pem::PemObject as _},
};
use std::{
    collections::HashMap,
    net::Ipv4Addr,
    path::Path,
    sync::{Arc, LazyLock, Mutex, PoisonError},
    time::{Duration, SystemTime},
};

/// 没有另外设置时，对方这么久没有动静就算超时。
pub const TIMEOUT: Duration = Duration::from_secs(30);

pub struct Net {
    pub tls: Arc<ClientConfig>,
    /// 空表示一直等。
    pub timeout: Option<Duration>,
    pub follow: bool,
    pub route: Route,
    pub jar: Option<cookies::Shared>,
}

impl From<Arc<ClientConfig>> for Net {
    fn from(tls: Arc<ClientConfig>) -> Self {
        Self { tls, timeout: Some(TIMEOUT), follow: true, route: Route::Direct, jar: None }
    }
}

// ---- 代理 ----

#[derive(Clone, Debug, PartialEq)]
pub struct Proxy {
    pub socks: bool,
    pub host: String,
    pub port: u16,
    pub user: String,
    pub password: String,
}

impl Proxy {
    /// 读 `127.0.0.1:7890`、`http://用户:密码@主机:端口` 或 `socks5://主机:端口`。
    pub fn parse(text: &str) -> Result<Self, String> {
        const HINT: &str = "代理地址要写成 主机:端口，SOCKS 代理前面加 socks5://";
        let (scheme, rest) = text.trim().split_once("://").unwrap_or(("http", text.trim()));
        let socks = match scheme.to_ascii_lowercase().as_str() {
            "http" => false,
            "socks5" | "socks5h" | "socks" => true,
            _ => return Err(HINT.into()),
        };
        let rest = rest.split('/').next().unwrap_or_default();
        let (login, address) = rest.rsplit_once('@').unwrap_or(("", rest));
        let (user, password) = login.split_once(':').unwrap_or((login, ""));
        let (host, port) = address.rsplit_once(':').ok_or(HINT)?;
        let host = host.trim_start_matches('[').trim_end_matches(']');
        let port = port.parse().map_err(|_| HINT)?;
        if host.is_empty() || host.contains(' ') {
            return Err(HINT.into());
        }
        Ok(Self { socks, host: host.into(), port, user: percent(user), password: percent(password) })
    }
}

#[derive(Clone)]
pub enum Route {
    Direct,
    /// 每次发送时读系统设置，系统里改了马上生效。
    System,
    /// 固定的代理，和不走代理的地址。
    Fixed(Proxy, String),
}

impl Route {
    /// 访问这个主机要经过哪个代理。
    pub fn proxy(&self, secure: bool, host: &str) -> Option<Proxy> {
        match self {
            Self::Direct => None,
            Self::Fixed(proxy, skip) => (!skips(host, skip.split([',', ';', ' ', '\n']))).then(|| proxy.clone()),
            Self::System => {
                if skips(host, ["localhost", "127.*", "::1"].into_iter()) {
                    return None;
                }
                let System { http, https, socks, skip } = System::from_env().or_else(System::read)?;
                if skips(host, skip.iter().map(String::as_str)) {
                    return None;
                }
                if secure { https } else { http }.or(socks)
            }
        }
    }
}

/// 主机在不在“不走代理”的列表里。支持 `*`、网段、`<local>`；写域名时包括子域名。
fn skips<'a>(host: &str, mut rules: impl Iterator<Item = &'a str>) -> bool {
    let host = host.to_ascii_lowercase();
    let ip = host.parse::<Ipv4Addr>().ok().map(u32::from);
    rules.any(|rule| {
        let rule = rule.trim().to_ascii_lowercase();
        if rule.is_empty() {
            return false;
        }
        if rule == "<local>" {
            return !host.contains(['.', ':']);
        }
        if let Some((base, bits)) = rule.split_once('/') {
            // 系统里会写成 169.254/16 这样，后面的补 0
            let mut parts: Vec<&str> = base.split('.').collect();
            parts.resize(4, "0");
            let (Some(ip), Ok(base), Ok(bits @ 0..=32)) = (ip, parts.join(".").parse::<Ipv4Addr>(), bits.parse::<u32>()) else { return false };
            let mask = u32::MAX.checked_shl(32 - bits).unwrap_or(0);
            return ip & mask == u32::from(base) & mask;
        }
        if rule.contains('*') {
            return glob(&rule, &host);
        }
        let name = rule.trim_start_matches('.');
        host == name || host.strip_suffix(name).is_some_and(|rest| rest.ends_with('.'))
    })
}

fn glob(rule: &str, text: &str) -> bool {
    let parts: Vec<&str> = rule.split('*').collect();
    let (first, last) = (parts[0], parts[parts.len() - 1]);
    if text.len() < first.len() + last.len() || !text.starts_with(first) || !text.ends_with(last) {
        return false;
    }
    let mut rest = &text[first.len()..text.len() - last.len()];
    parts[1..parts.len() - 1].iter().all(|part| match rest.find(part) {
        Some(at) => {
            rest = &rest[at + part.len()..];
            true
        }
        None => false,
    })
}

/// 系统里设置的代理。自动配置脚本（PAC）读不了，当作没有代理。
#[derive(Default)]
struct System {
    http: Option<Proxy>,
    https: Option<Proxy>,
    socks: Option<Proxy>,
    skip: Vec<String>,
}

impl System {
    /// 从终端启动时可能带着环境变量，写法和 cURL 一样。
    fn from_env() -> Option<Self> {
        let read = |name: &str| [name.to_string(), name.to_uppercase()].iter().find_map(|n| std::env::var(n).ok()).filter(|v| !v.is_empty());
        let proxy = |name| read(name).and_then(|v| Proxy::parse(&v).ok());
        let all = proxy("all_proxy");
        let (http, https) = (proxy("http_proxy").or(all.clone()), proxy("https_proxy").or(all));
        let skip = read("no_proxy").unwrap_or_default().split(',').map(str::to_string).collect();
        (http.is_some() || https.is_some()).then_some(Self { http, https, socks: None, skip })
    }

    #[cfg(target_os = "macos")]
    fn read() -> Option<Self> {
        use system_configuration::{
            core_foundation::{
                array::CFArray,
                base::{CFType, TCFType as _},
                number::CFNumber,
                string::CFString,
            },
            dynamic_store::SCDynamicStoreBuilder,
        };
        let all = SCDynamicStoreBuilder::new("Roundtrip").build()?.get_proxies()?;
        let get = |key: String| all.find(CFString::new(&key));
        let number = |key: String| get(key)?.downcast::<CFNumber>()?.to_i64();
        let proxy = |name: &str, socks| {
            number(format!("{name}Enable")).filter(|on| *on == 1)?;
            let host = get(format!("{name}Proxy"))?.downcast::<CFString>()?.to_string();
            let port = number(format!("{name}Port"))? as u16;
            (!host.is_empty()).then(|| Proxy { socks, host, port, user: String::new(), password: String::new() })
        };
        let mut skip: Vec<String> = vec![];
        if let Some(list) = get("ExceptionsList".into()).and_then(|v| v.downcast::<CFArray>()) {
            // SAFETY: 数组里都是有效的 CF 对象，wrap 时会各自加一次引用
            skip.extend(list.iter().filter_map(|item| unsafe { CFType::wrap_under_get_rule(*item) }.downcast::<CFString>()).map(|s| s.to_string()));
        }
        if number("ExcludeSimpleHostnames".into()) == Some(1) {
            skip.push("<local>".into());
        }
        Some(Self { http: proxy("HTTP", false), https: proxy("HTTPS", false), socks: proxy("SOCKS", true), skip })
    }

    #[cfg(windows)]
    fn read() -> Option<Self> {
        let key = windows_registry::CURRENT_USER.open("Software\\Microsoft\\Windows\\CurrentVersion\\Internet Settings").ok()?;
        if key.get_u32("ProxyEnable").ok()? != 1 {
            return None;
        }
        // 一个地址管全部，或者 http=…;https=…;socks=…
        let text = key.get_string("ProxyServer").ok()?;
        let one = |name: &str| {
            let part = text.split(';').find_map(|p| p.trim().strip_prefix(name)?.strip_prefix('=').map(str::to_string));
            let part = part.or_else(|| (name != "socks" && !text.contains('=')).then(|| text.clone()))?;
            let mut proxy = Proxy::parse(&part).ok()?;
            proxy.socks |= name == "socks";
            Some(proxy)
        };
        let skip = key.get_string("ProxyOverride").unwrap_or_default().split(';').map(str::to_string).collect();
        Some(Self { http: one("http"), https: one("https"), socks: one("socks"), skip })
    }

    #[cfg(not(any(target_os = "macos", windows)))]
    fn read() -> Option<Self> {
        None
    }
}

// ---- 证书 ----

/// 对方的证书怎么检查。
#[derive(Debug)]
struct Verifier {
    /// 空表示什么都不检查。
    inner: Option<Arc<WebPkiServerVerifier>>,
    /// 用户自己选的证书。服务端直接用其中一张时也算可信，不要求它是签发机构的证书。
    own: Vec<CertificateDer<'static>>,
    schemes: Vec<SignatureScheme>,
}

impl ServerCertVerifier for Verifier {
    fn verify_server_cert(&self, cert: &CertificateDer<'_>, others: &[CertificateDer<'_>], name: &ServerName<'_>, ocsp: &[u8], now: UnixTime) -> Result<ServerCertVerified, rustls::Error> {
        match &self.inner {
            Some(inner) if !self.own.iter().any(|own| own == cert) => inner.verify_server_cert(cert, others, name, ocsp, now),
            _ => Ok(ServerCertVerified::assertion()),
        }
    }

    // 证书是公开的，签名才能证明对方真的有私钥，所以只有完全不检查时才跳过
    fn verify_tls12_signature(&self, message: &[u8], cert: &CertificateDer<'_>, signed: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.inner.as_ref().map_or_else(|| Ok(HandshakeSignatureValid::assertion()), |inner| inner.verify_tls12_signature(message, cert, signed))
    }

    fn verify_tls13_signature(&self, message: &[u8], cert: &CertificateDer<'_>, signed: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.inner.as_ref().map_or_else(|| Ok(HandshakeSignatureValid::assertion()), |inner| inner.verify_tls13_signature(message, cert, signed))
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.schemes.clone()
    }
}

/// 系统钥匙串或证书库里信任的签发机构，公司装在电脑上的也在里面。读一次要几十毫秒，只读一次。
static SYSTEM_ROOTS: LazyLock<Vec<CertificateDer<'static>>> = LazyLock::new(|| rustls_native_certs::load_native_certs().certs);

type Key = (bool, String, Option<SystemTime>);
/// 设置没变就用同一份，连接才能复用。
static CONFIGS: LazyLock<Mutex<HashMap<Key, Arc<ClientConfig>>>> = LazyLock::new(Mutex::default);

/// `insecure` 不检查证书；`ca` 是另外信任的证书文件，可以为空。
pub fn tls(insecure: bool, ca: &str) -> Result<Arc<ClientConfig>, String> {
    let ca = if insecure { "" } else { ca };
    let changed = std::fs::metadata(ca).and_then(|m| m.modified()).ok();
    let mut configs = CONFIGS.lock().unwrap_or_else(PoisonError::into_inner);
    let key = (insecure, ca.to_string(), changed);
    if let Some(config) = configs.get(&key) {
        return Ok(config.clone());
    }
    let own = if ca.is_empty() { vec![] } else { read_certs(Path::new(ca))? };
    #[allow(deprecated)] // 后量子算法要换成体积大得多的 aws-lc
    let provider: Arc<CryptoProvider> = Arc::new(rustls::crypto::ring::default_provider());
    let inner = if insecure {
        None
    } else {
        let mut roots = RootCertStore { roots: webpki_roots::TLS_SERVER_ROOTS.to_vec() };
        roots.add_parsable_certificates(SYSTEM_ROOTS.iter().cloned());
        roots.add_parsable_certificates(own.iter().cloned());
        Some(WebPkiServerVerifier::builder_with_provider(Arc::new(roots), provider.clone()).build().map_err(|e| e.to_string())?)
    };
    let schemes = provider.signature_verification_algorithms.supported_schemes();
    let builder = ClientConfig::builder_with_provider(provider).with_safe_default_protocol_versions().expect("内置 TLS 版本可用");
    let config = Arc::new(builder.dangerous().with_custom_certificate_verifier(Arc::new(Verifier { inner, own, schemes })).with_no_client_auth());
    configs.insert(key, config.clone());
    Ok(config)
}

/// PEM 里可以有好几张证书；也认单张的 DER。
fn read_certs(path: &Path) -> Result<Vec<CertificateDer<'static>>, String> {
    let data = std::fs::read(path).map_err(|_| format!("读不到证书文件 {}", path.display()))?;
    let mut list: Vec<_> = CertificateDer::pem_slice_iter(&data).flatten().collect();
    if list.is_empty() && data.first() == Some(&0x30) {
        list.push(CertificateDer::from(data));
    }
    if list.is_empty() { Err(format!("{} 里没有证书", path.display())) } else { Ok(list) }
}
