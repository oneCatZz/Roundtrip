//! 内置函数：在地址、参数、请求头、鉴权和请求体里写 `{{uuid.v4}}`，发送时换成当时算出来的值。

use std::time::{SystemTime, UNIX_EPOCH};

/// 函数名和说明；说明显示时再翻译。
pub static LIST: [(&str, &str); 12] = [
    ("uuid.v4", "随机的 UUID"),
    ("uuid.v7", "按时间排序的 UUID"),
    ("uuid.v1", "带时间的 UUID，第 1 版"),
    ("uuid.v6", "带时间的 UUID，第 6 版"),
    ("time.unix", "当前时间戳，秒"),
    ("time.unix_ms", "当前时间戳，毫秒"),
    ("time.iso", "当前时间，ISO 8601 格式"),
    ("time.now", "当前日期和时间"),
    ("time.date", "今天的日期"),
    ("random.int", "0 到 999999 的随机整数"),
    ("random.string", "16 位随机字母和数字"),
    ("random.hex", "32 位随机十六进制"),
];

pub fn exists(name: &str) -> bool {
    LIST.iter().any(|(known, _)| *known == name)
}

/// 算出一个值，每次都不一样；不认识的返回空。
pub fn call(name: &str) -> Option<String> {
    let local = |format: &str| chrono::Local::now().format(format).to_string();
    let since = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    Some(match name {
        "uuid.v1" => uuid(1),
        "uuid.v4" => uuid(4),
        "uuid.v6" => uuid(6),
        "uuid.v7" => uuid(7),
        "time.unix" => since.as_secs().to_string(),
        "time.unix_ms" => since.as_millis().to_string(),
        "time.iso" => chrono::Utc::now().format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string(),
        "time.now" => local("%Y-%m-%d %H:%M:%S"),
        "time.date" => local("%Y-%m-%d"),
        "random.int" => (u64::from_be_bytes(random()) % 1_000_000).to_string(),
        "random.string" => random::<16>().iter().map(|b| b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789"[*b as usize % 62] as char).collect(),
        "random.hex" => format!("{:032x}", u128::from_be_bytes(random())),
        _ => return None,
    })
}

fn random<const N: usize>() -> [u8; N] {
    let mut out = [0; N];
    #[allow(deprecated)] // 只用它的随机数，和 `net::tls` 是同一个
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
