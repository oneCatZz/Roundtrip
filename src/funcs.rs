//! 内置函数：在地址、参数、请求头、鉴权和请求体里写 {{uuid.v4}} 或者 {{md5(内容)}}，发送时换成当时算出来的值。

use crate::model::Vars;
use base64::{
    Engine as _,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
};
use chrono::{DateTime, Local, Utc};
use md5::{Digest as _, Md5};
use ring::{digest, hmac};
use std::time::{SystemTime, UNIX_EPOCH};

/// 函数名、说明和参数；说明显示时再翻译，参数为空表示直接写名字就行。
pub static LIST: &[(&str, &str, &str)] = &[
    ("uuid.v4", "随机的 UUID", ""),
    ("uuid.v7", "按时间排序的 UUID", ""),
    ("uuid.v1", "带时间的 UUID，第 1 版", ""),
    ("uuid.v6", "带时间的 UUID，第 6 版", ""),
    ("time.unix", "当前时间戳，秒", ""),
    ("time.unix_ms", "当前时间戳，毫秒", ""),
    ("time.iso", "当前时间，ISO 8601 格式", ""),
    ("time.now", "当前日期和时间", ""),
    ("time.date", "今天的日期", ""),
    ("random.int", "0 到 999999 的随机整数", ""),
    ("random.string", "16 位随机字母和数字", ""),
    ("random.hex", "32 位随机十六进制", ""),
    ("nonce", "随机字符串，同一次发送里每一处都一样", ""),
    ("request.body", "这次发送的文本请求体，用来算签名", ""),
    ("md5", "MD5，十六进制", "text"),
    ("sha1", "SHA-1，十六进制", "text"),
    ("sha256", "SHA-256，十六进制", "text"),
    ("sha512", "SHA-512，十六进制", "text"),
    ("md5_base64", "MD5，Base64", "text"),
    ("sha256_base64", "SHA-256，Base64", "text"),
    ("hmac.sha1", "HMAC-SHA1，十六进制", "key, text"),
    ("hmac.sha256", "HMAC-SHA256，十六进制", "key, text"),
    ("hmac.sha512", "HMAC-SHA512，十六进制", "key, text"),
    ("hmac.sha1_base64", "HMAC-SHA1，Base64", "key, text"),
    ("hmac.sha256_base64", "HMAC-SHA256，Base64", "key, text"),
    ("hmac.sha512_base64", "HMAC-SHA512，Base64", "key, text"),
    ("base64.encode", "Base64 编码", "text"),
    ("base64.encode_url", "Base64 编码，能直接放进地址", "text"),
    ("base64.decode", "Base64 解码", "text"),
    ("url.encode", "地址编码", "text"),
    ("upper", "转成大写", "text"),
    ("lower", "转成小写", "text"),
];

/// 同一次发送里只算一次的，签名里用到的和请求头里写的才一样。
const FIXED: [&str; 6] = ["time.unix", "time.unix_ms", "time.iso", "time.now", "time.date", "nonce"];

/// 不用参数、直接写名字的函数。
pub fn exists(name: &str) -> bool {
    LIST.iter().any(|(known, _, args)| *known == name && args.is_empty())
}

/// 算出一个值；不认识的返回空。
pub fn call(name: &str) -> Option<String> {
    at(name, Utc::now())
}

fn at(name: &str, now: DateTime<Utc>) -> Option<String> {
    let local = |format: &str| now.with_timezone(&Local).format(format).to_string();
    let letters = || -> String { random::<16>().iter().map(|b| b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789"[*b as usize % 62] as char).collect() };
    Some(match name {
        "uuid.v1" => uuid(1),
        "uuid.v4" => uuid(4),
        "uuid.v6" => uuid(6),
        "uuid.v7" => uuid(7),
        "time.unix" => now.timestamp().to_string(),
        "time.unix_ms" => now.timestamp_millis().to_string(),
        "time.iso" => now.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string(),
        "time.now" => local("%Y-%m-%d %H:%M:%S"),
        "time.date" => local("%Y-%m-%d"),
        "random.int" => (u64::from_be_bytes(random()) % 1_000_000).to_string(),
        "random.string" | "nonce" => letters(),
        "random.hex" => format!("{:032x}", u128::from_be_bytes(random())),
        // 组装请求时会换成真正的内容
        "request.body" => String::new(),
        _ => return None,
    })
}

/// 组装一个请求之前，把整次发送里要保持一样的值先算好。
pub fn freeze(vars: &Vars) -> Vars {
    let (now, mut out) = (Utc::now(), vars.clone());
    for name in FIXED {
        if !out.contains_key(name)
            && let Some(value) = at(name, now)
        {
            out.insert(name.into(), value);
        }
    }
    out
}

// ---- 带参数的写法 ----

/// 大括号里的内容：一个名字，或者带参数的函数，参数还可以是函数。
pub enum Expr<'a> {
    Text(&'a str),
    Name(&'a str),
    Call(&'a str, Vec<Expr<'a>>),
}

/// 读 md5(app_id, '固定文字', time.unix) 这样的写法；不是名字也不是函数就返回空。
pub fn parse(text: &str) -> Option<Expr<'_>> {
    let mut rest = text;
    let expr = read(&mut rest, 0)?;
    (rest.trim().is_empty() && !matches!(expr, Expr::Text(_))).then_some(expr)
}

fn read<'a>(rest: &mut &'a str, depth: usize) -> Option<Expr<'a>> {
    let text: &'a str = rest.trim_start();
    let first = text.chars().next()?;
    if first == '\'' || first == '"' {
        let len = text[1..].find(first)?;
        *rest = &text[len + 2..];
        return Some(Expr::Text(&text[1..len + 1]));
    }
    let len = text.find(|c: char| !(c.is_alphanumeric() || "_-.".contains(c))).unwrap_or(text.len());
    let (name, tail) = text.split_at(len);
    if name.is_empty() || depth > 8 {
        return None;
    }
    let Some(mut tail) = tail.trim_start().strip_prefix('(') else {
        *rest = tail;
        // 参数里的数字就是数字，不是变量
        return Some(if depth > 0 && name.bytes().all(|b| b.is_ascii_digit()) { Expr::Text(name) } else { Expr::Name(name) });
    };
    let mut args = vec![];
    if let Some(after) = tail.trim_start().strip_prefix(')') {
        *rest = after;
        return Some(Expr::Call(name, args));
    }
    loop {
        args.push(read(&mut tail, depth + 1)?);
        tail = tail.trim_start();
        if let Some(after) = tail.strip_prefix(')') {
            *rest = after;
            return Some(Expr::Call(name, args));
        }
        tail = tail.strip_prefix(',')?;
    }
}

/// 用到的所有名字，包括不用参数的函数。
pub fn names<'a>(expr: &Expr<'a>, out: &mut Vec<&'a str>) {
    match expr {
        Expr::Text(_) => {}
        Expr::Name(name) => out.push(*name),
        Expr::Call(_, args) => args.iter().for_each(|arg| names(arg, out)),
    }
}

/// 算出结果；缺变量、没有这个函数或者参数不对就返回空。
pub fn eval(expr: &Expr, vars: &Vars) -> Option<String> {
    match expr {
        Expr::Text(text) => Some(text.to_string()),
        Expr::Name(name) => vars.get(*name).cloned().or_else(|| call(name)),
        Expr::Call(name, args) if args.is_empty() => vars.get(*name).cloned().or_else(|| call(name)),
        Expr::Call(name, args) => {
            let args: Option<Vec<String>> = args.iter().map(|arg| eval(arg, vars)).collect();
            apply(name, &args?)
        }
    }
}

/// 有好几个参数时先连起来再算；HMAC 的第一个参数是密钥。
fn apply(name: &str, args: &[String]) -> Option<String> {
    let text = args.concat();
    let (plain, base64) = name.strip_suffix("_base64").map_or((name, false), |plain| (plain, true));
    let show = |bytes: &[u8]| if base64 { STANDARD.encode(bytes) } else { bytes.iter().map(|b| format!("{b:02x}")).collect() };
    let hash = |algorithm: &'static digest::Algorithm| show(digest::digest(algorithm, text.as_bytes()).as_ref());
    let sign = |algorithm: hmac::Algorithm| {
        let (key, rest) = args.split_first().filter(|(_, rest)| !rest.is_empty())?;
        Some(show(hmac::sign(&hmac::Key::new(algorithm, key.as_bytes()), rest.concat().as_bytes()).as_ref()))
    };
    match plain {
        "md5" => return Some(show(Md5::digest(text.as_bytes()).as_slice())),
        "sha1" => return Some(hash(&digest::SHA1_FOR_LEGACY_USE_ONLY)),
        "sha256" => return Some(hash(&digest::SHA256)),
        "sha512" => return Some(hash(&digest::SHA512)),
        "hmac.sha1" => return sign(hmac::HMAC_SHA1_FOR_LEGACY_USE_ONLY),
        "hmac.sha256" => return sign(hmac::HMAC_SHA256),
        "hmac.sha512" => return sign(hmac::HMAC_SHA512),
        _ => {}
    }
    Some(match name {
        "base64.encode" => STANDARD.encode(&text),
        "base64.encode_url" => URL_SAFE_NO_PAD.encode(&text),
        "base64.decode" => String::from_utf8(STANDARD.decode(text.trim()).ok()?).ok()?,
        "url.encode" => text.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect(),
        "upper" => text.to_uppercase(),
        "lower" => text.to_lowercase(),
        _ => return None,
    })
}

/// 一段随机文字，能直接放进地址。
pub fn token() -> String {
    URL_SAFE_NO_PAD.encode(random::<32>())
}

/// SHA-256 以后按地址能用的 Base64 写出来。
pub fn challenge(text: &str) -> String {
    URL_SAFE_NO_PAD.encode(digest::digest(&digest::SHA256, text.as_bytes()))
}

fn random<const N: usize>() -> [u8; N] {
    let mut out = [0; N];
    #[allow(deprecated)] // 只用它的随机数，和 net::tls 是同一个
    let provider = rustls::crypto::ring::default_provider();
    provider.secure_random.fill(&mut out).ok();
    out
}

/// 按 RFC 9562 拼出来；要用网卡地址的地方改用随机数。
fn uuid(version: u8) -> String {
    let noise = u128::from_be_bytes(random());
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    // 1582 年 10 月 15 日到现在有多少个 100 纳秒，占 60 位
    let ticks = (now.as_nanos() / 100 + 0x01B2_1DD2_1381_4000) & ((1 << 60) - 1);
    // 后一半是随机数，置位表示不是真的网卡地址
    let tail = (noise & u64::MAX as u128) | (1 << 40);
    let bits = match version {
        1 => ((ticks & 0xffff_ffff) << 96) | (((ticks >> 32) & 0xffff) << 80) | ((ticks >> 48) << 64) | tail,
        6 => ((ticks >> 28) << 96) | (((ticks >> 12) & 0xffff) << 80) | ((ticks & 0xfff) << 64) | tail,
        7 => (now.as_millis() << 80) | (noise & ((1 << 80) - 1)),
        _ => noise,
    };
    // 版本号和变体各占固定的几位
    let bits = (bits & !(0xf << 76)) | ((version as u128) << 76);
    let bits = (bits & !(0b11 << 62)) | (0b10 << 62);
    let hex = format!("{bits:032x}");
    format!("{}-{}-{}-{}-{}", &hex[..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(text: &str, vars: &Vars) -> Option<String> {
        eval(&parse(text)?, vars)
    }

    /// 结果和公开的测试向量、Node 的 crypto 算出来的比对。
    #[test]
    fn digests_match_known_values() {
        let vars = Vars::from([("a".into(), "茶".into()), ("fox".into(), "The quick brown fox jumps over the lazy dog".into())]);
        for (text, expected) in [
            ("md5('abc')", "900150983cd24fb0d6963f7d28e17f72"),
            ("md5(a, 'abc')", "cc59063f72142943a616abcc48eebd78"),
            ("md5_base64('abc')", "kAFQmDzST7DWlj99KOF/cg=="),
            ("sha1('abc')", "a9993e364706816aba3e25717850c26c9cd0d89d"),
            ("sha256('abc')", "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"),
            ("sha256_base64('abc')", "ungWv48Bz+pBQUDeXa4iI7ADYaOWF3qctBD/YfIAFa0="),
            ("sha512('abc')", "ddaf35a193617abacc417349ae20413112e6fa4e89a97ea20a9eeee64b55d39a2192992a274fc1a836ba3c23a3feebbd454d4423643ce80e2a9ac94fa54ca49f"),
            ("hmac.sha1('key', fox)", "de7c9b85b8b78aa6bc8a7a36f70a90701c9db4d9"),
            ("hmac.sha256('key', fox)", "f7bc83f430538424b13298e6aa6fb143ef4d59a14946175997479dbc2d1a3cd8"),
            ("hmac.sha512('key', fox)", "b42af09057bac1e2d41708e48a902e09b5ff7f12ab428a4fe86653c73dd248fb82f948a549f7b791a5b41915ee4d1ec3935357e4e2317250d0372afa2ebeeb3a"),
            ("hmac.sha256_base64('key', fox)", "97yD9DBThCSxMpjmqm+xQ+9NWaFJRhdZl0edvC0aPNg="),
            ("upper(md5('abc'))", "900150983CD24FB0D6963F7D28E17F72"),
            ("base64.encode(\"a?>\", '~')", "YT8+fg=="),
            ("base64.encode_url('a?>~')", "YT8-fg"),
            ("base64.decode('6Iy2')", "茶"),
            ("url.encode('a b/茶')", "a%20b%2F%E8%8C%B6"),
        ] {
            assert_eq!(run(text, &vars).as_deref(), Some(expected), "{text}");
        }
        // RFC 7636 附录 B
        assert_eq!(challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"), "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM");
    }

    #[test]
    fn wrong_calls_have_no_value() {
        let vars = Vars::new();
        for text in ["md5(", "md5('a'", "md5('a) ", "md5('a') x", "'a'", ""] {
            assert!(parse(text).is_none(), "{text}");
        }
        for text in ["nope('a')", "md5(nope)", "hmac.sha256('only key')", "base64.decode('***')", "md5()"] {
            assert_eq!(run(text, &vars), None, "{text}");
        }
        let mut used = vec![];
        names(&parse("md5(a, upper(b), 'c', 12, nonce)").unwrap(), &mut used);
        assert_eq!(used, ["a", "b", "nonce"]);
    }

    #[test]
    fn every_function_works() {
        for (name, _, args) in LIST {
            let text = match *args {
                "" => name.to_string(),
                "text" => format!("{name}('YWJj')"),
                _ => format!("{name}('k', 'v')"),
            };
            assert!(run(&text, &Vars::new()).is_some(), "{text}");
        }
        let vars = freeze(&Vars::from([("time.unix".into(), "自己的".into())]));
        assert_eq!(vars["time.unix"], "自己的", "同名的变量优先");
        assert!(FIXED.iter().all(|name| vars.contains_key(*name)));
    }
}
