//! Cookie：按项目存在本机的配置目录，不进集合文件夹；发送时自动带上。

use serde::{Deserialize, Serialize};
use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::{SystemTime, UNIX_EPOCH},
};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Cookie {
    pub name: String,
    pub value: String,
    pub domain: String,
    /// 只发给这个主机，不包括子域名。
    #[serde(default)]
    pub exact: bool,
    pub path: String,
    #[serde(default)]
    pub secure: bool,
    /// 到期的 Unix 时间；没写到期时间的一直留着，直到手动清除。
    #[serde(default)]
    pub expires: Option<i64>,
}

/// 一个项目的 Cookie。
#[derive(Default)]
pub struct Jar {
    pub list: Vec<Cookie>,
    file: PathBuf,
}

/// 界面和后台请求共用一份。
pub type Shared = Arc<Mutex<Jar>>;

/// 最多留这么多条，超过就从最早的丢起。
const LIMIT: usize = 1000;

pub fn lock(jar: &Shared) -> MutexGuard<'_, Jar> {
    jar.lock().unwrap_or_else(PoisonError::into_inner)
}

fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

impl Jar {
    pub fn open(file: PathBuf) -> Self {
        let mut list: Vec<Cookie> = fs::read_to_string(&file).ok().and_then(|text| serde_json::from_str(&text).ok()).unwrap_or_default();
        list.retain(|c| c.expires.is_none_or(|at| at > now()));
        Self { list, file }
    }

    /// Cookie 等于登录凭证，文件只让自己读。
    pub fn save(&self) -> io::Result<()> {
        if self.file.as_os_str().is_empty() {
            return Ok(());
        }
        if self.list.is_empty() {
            return match fs::remove_file(&self.file) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
                _ => Ok(()),
            };
        }
        write_private(&self.file, &serde_json::to_vec_pretty(&self.list)?)
    }

    /// 发给这个地址要带的 Cookie；`own` 是请求里自己写的，同名的以它为准。
    pub fn header(&self, secure: bool, host: &str, path: &str, own: &str) -> Option<String> {
        let (host, path, now) = (host.to_ascii_lowercase(), path.split('?').next().unwrap_or("/"), now());
        let own = own.trim().trim_end_matches(';');
        let taken = |name: &str| own.split(';').any(|p| p.split('=').next().unwrap_or_default().trim() == name);
        let mut found: Vec<&Cookie> = self.list.iter().filter(|c| c.fits(secure, &host, path) && c.expires.is_none_or(|at| at > now) && !taken(&c.name)).collect();
        if found.is_empty() {
            return None;
        }
        // 路径更具体的排前面
        found.sort_by_key(|c| std::cmp::Reverse(c.path.len()));
        let mut parts: Vec<String> = found.iter().map(|c| format!("{}={}", c.name, c.value)).collect();
        if !own.is_empty() {
            parts.insert(0, own.into());
        }
        Some(parts.join("; "))
    }

    /// 收下响应里的 Set-Cookie，返回有没有变化。
    pub fn take<'a>(&mut self, host: &str, path: &str, lines: impl Iterator<Item = &'a str>) -> bool {
        let mut changed = false;
        for cookie in lines.filter_map(|line| parse(line, &host.to_ascii_lowercase(), path)) {
            let same = |c: &Cookie| (&c.name, &c.domain, &c.path) == (&cookie.name, &cookie.domain, &cookie.path);
            let old = self.list.iter().position(same);
            // 到期时间写成过去，意思是删除
            let gone = cookie.expires.is_some_and(|at| at <= now());
            match old {
                Some(at) if gone => drop(self.list.remove(at)),
                Some(at) if self.list[at] == cookie => continue,
                Some(at) => self.list[at] = cookie,
                None if gone => continue,
                None => self.list.push(cookie),
            }
            changed = true;
        }
        let extra = self.list.len().saturating_sub(LIMIT);
        self.list.drain(..extra);
        changed
    }
}

/// 写一个只有当前用户能读的文件；先写临时文件再换名，不会留下半个文件。
pub fn write_private(path: &Path, data: &[u8]) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let temp = path.with_extension("tmp~");
    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    io::Write::write_all(&mut options.open(&temp)?, data)?;
    fs::rename(&temp, path)
}

impl Cookie {
    fn fits(&self, secure: bool, host: &str, path: &str) -> bool {
        let local = matches!(host, "localhost" | "127.0.0.1" | "::1");
        let near = host == self.domain || !self.exact && host.strip_suffix(&self.domain).is_some_and(|rest| rest.ends_with('.'));
        let under = path.strip_prefix(self.path.as_str()).is_some_and(|rest| rest.is_empty() || self.path.ends_with('/') || rest.starts_with('/'));
        near && under && (!self.secure || secure || local)
    }
}

/// 读一行 Set-Cookie；写给别的网站的不收。
fn parse(line: &str, host: &str, path: &str) -> Option<Cookie> {
    let mut parts = line.split(';');
    let (name, value) = parts.next()?.split_once('=')?;
    let (name, value) = (name.trim(), value.trim());
    if name.is_empty() {
        return None;
    }
    // 没写路径时，取请求地址里最后一个 / 之前的部分
    let path = path.split('?').next().unwrap_or("/");
    let folder = path.rfind('/').map_or("/", |at| if at == 0 { "/" } else { &path[..at] });
    let mut cookie = Cookie { name: name.into(), value: value.into(), domain: host.into(), exact: true, path: folder.into(), secure: false, expires: None };
    let mut age = None;
    for part in parts {
        let (key, value) = part.split_once('=').unwrap_or((part, ""));
        let value = value.trim();
        match key.trim().to_ascii_lowercase().as_str() {
            "domain" => {
                let domain = value.trim_start_matches('.').to_ascii_lowercase();
                if domain.is_empty() || domain == host && host.parse::<std::net::IpAddr>().is_ok() {
                    continue;
                }
                let parent = domain.contains('.') && host.strip_suffix(domain.as_str()).is_some_and(|rest| rest.ends_with('.')) && host.parse::<std::net::IpAddr>().is_err();
                if domain != host && !parent {
                    return None;
                }
                (cookie.domain, cookie.exact) = (domain, false);
            }
            "path" if value.starts_with('/') => cookie.path = value.into(),
            "secure" => cookie.secure = true,
            "max-age" => age = value.parse::<i64>().ok(),
            "expires" => cookie.expires = date(value),
            _ => {}
        }
    }
    if let Some(age) = age {
        cookie.expires = Some(if age <= 0 { 0 } else { now().saturating_add(age) });
    }
    Some(cookie)
}

/// 形如 `Wed, 09 Jun 2027 10:18:14 GMT`，也有用 - 连接或者两位年份的。
fn date(text: &str) -> Option<i64> {
    let text = text.split_once(',').map_or(text, |(_, rest)| rest).trim().trim_end_matches("GMT").trim().replace('-', " ");
    let read = |format| chrono::NaiveDateTime::parse_from_str(&text, format).ok();
    // 四位年份用两位的格式读会剩下内容，所以先试两位的
    read("%d %b %y %H:%M:%S").or_else(|| read("%d %b %Y %H:%M:%S")).map(|t| t.and_utc().timestamp())
}
