//! 历史记录：每个项目一个文件夹，`index.json` 是列表，每次的请求和响应各存成文件，要看的时候才读。
//! 读写都在同一个后台线程里按顺序做，不会互相打断，界面也不用等。

use crate::{
    app::{Outcome, encode_form},
    body::Content,
    cookies::write_private,
    http::{Hop, Phase, Response, Sent},
    model::{self, Assert, Checked, Endpoint, Extracted},
};
use chrono::Datelike as _;
use futures_channel::oneshot;
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    fs, io,
    path::{Path, PathBuf},
    sync::{LazyLock, mpsc},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

/// 每个项目最多留这么多条，再多就删掉最早的。
const MAX_VISITS: usize = 500;
/// 内容一共最多占这么多，再多就从最早的开始只留状态。
const MAX_BYTES: u64 = 1024 * 1024 * 1024;

#[derive(Clone, Serialize, Deserialize)]
pub struct Visit {
    /// 收到响应的时间，单位是毫秒；同一个项目里不重复，越新越大。
    pub key: usize,
    /// 接口的文件，相对集合文件夹。
    path: String,
    pub name: String,
    #[serde(default)]
    pub environment: Option<String>,
    /// 状态码，出错时为空。
    pub status: Option<u16>,
    /// 内容占多少字节；空表示占用太多，已经清掉了。
    pub size: Option<u64>,
    /// 接口的编号，只在这次运行里有效；接口已经不在了就是 0。
    #[serde(skip)]
    pub id: usize,
}

impl Visit {
    /// 今天的只写时间，更早的加上日期；`brief` 时日期后面不写秒。
    pub fn when(&self, brief: bool) -> String {
        let Some(at) = chrono::DateTime::from_timestamp_millis(self.key as i64) else { return String::new() };
        let (at, now) = (at.with_timezone(&chrono::Local), chrono::Local::now());
        let format = match () {
            _ if at.date_naive() == now.date_naive() => "%H:%M:%S",
            _ if at.year() != now.year() => "%Y-%m-%d %H:%M",
            _ if brief => "%m-%d %H:%M",
            _ => "%m-%d %H:%M:%S",
        };
        at.format(format).to_string()
    }
}

/// 一次请求和响应的内容；响应体另外存。
#[derive(Serialize, Deserialize)]
struct Detail {
    folder: String,
    /// 和集合里的文件一样的写法，写死的密钥不在里面。
    endpoint: String,
    result: Result<Reply, String>,
}

#[derive(Serialize, Deserialize)]
struct Reply {
    sent: Sent,
    reason: String,
    headers: Vec<(String, String)>,
    timing: Vec<(Phase, Duration)>,
    checks: Vec<(Assert, Checked)>,
    extracted: Vec<Extracted>,
    hops: Vec<Hop>,
}

/// 读出来的一条：当时的接口，以及响应或者错误。
pub type Loaded = io::Result<(Endpoint, Result<Outcome, String>)>;

#[derive(Default)]
pub struct History {
    dir: PathBuf,
    /// 新的在前。
    pub visits: Vec<Visit>,
}

// ---- 后台线程 ----

type Job = Box<dyn FnOnce() + Send>;

static WORKER: LazyLock<mpsc::Sender<Job>> = LazyLock::new(|| {
    let (tx, rx) = mpsc::channel::<Job>();
    std::thread::spawn(move || rx.into_iter().for_each(|job| job()));
    tx
});

/// 排在前面的读写之后执行；不等结果也会做完。
fn later<T: Send + 'static>(job: impl FnOnce() -> T + Send + 'static) -> oneshot::Receiver<T> {
    let (tx, rx) = oneshot::channel();
    WORKER.send(Box::new(move || drop(tx.send(job())))).ok();
    rx
}

/// 等已经排上的读写做完，退出和切换项目时用。
pub fn settle() {
    let (tx, rx) = mpsc::channel();
    WORKER.send(Box::new(move || {
        tx.send(()).ok();
    }))
    .ok();
    rx.recv_timeout(Duration::from_secs(10)).ok();
}

// ---- 文件 ----

fn index(dir: &Path) -> PathBuf {
    dir.join("index.json")
}

fn detail(dir: &Path, key: usize) -> PathBuf {
    dir.join(format!("{key}.json"))
}

fn body(dir: &Path, key: usize) -> PathBuf {
    dir.join(format!("{key}.body"))
}

/// 本来就不在也算删掉了。
fn gone(result: io::Result<()>) -> io::Result<()> {
    result.or_else(|e| if e.kind() == io::ErrorKind::NotFound { Ok(()) } else { Err(e) })
}

fn discard(dir: &Path, keys: &[usize]) -> io::Result<()> {
    keys.iter().try_for_each(|key| gone(fs::remove_file(detail(dir, *key))).and(gone(fs::remove_file(body(dir, *key)))))
}

/// 清掉上次没来得及写完或删掉的文件。
fn sweep(dir: &Path, kept: &HashSet<String>) {
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        let known = path.file_stem().is_some_and(|stem| stem == "index" || kept.contains(&*stem.to_string_lossy()));
        if !known || path.extension().is_some_and(|e| e == "tmp~") {
            fs::remove_file(path).ok();
        }
    }
}

const HIDDEN: &str = "••••••";

/// 钥匙串里的密钥不能跟着历史记录写进文件；也要认得转义以后的样子。
fn hide(text: &str, secrets: &[String]) -> String {
    // 太短的多半会碰巧和别的内容一样
    secrets.iter().filter(|s| s.chars().count() >= 4).fold(text.to_string(), |text, secret| {
        let quoted = serde_json::Value::from(secret.as_str()).to_string();
        [secret.as_str(), &quoted[1..quoted.len() - 1], &encode_form(secret)].iter().fold(text, |text, form| if text.contains(form) { text.replace(form, HIDDEN) } else { text })
    })
}

fn hide_sent(sent: &Sent, secrets: &[String]) -> Sent {
    let headers = sent.headers.iter().map(|(name, value)| {
        let private = ["authorization", "proxy-authorization", "cookie"].contains(&name.to_ascii_lowercase().as_str()) || model::is_secret(name);
        (name.clone(), if private { HIDDEN.into() } else { hide(value, secrets) })
    });
    Sent { line: hide(&sent.line, secrets), headers: headers.collect(), body: hide(&sent.body, secrets) }
}

impl History {
    /// 打开一个项目的历史记录；`id_of` 按文件找到接口的编号。
    pub fn open(dir: PathBuf, id_of: impl Fn(&str) -> Option<usize>) -> Self {
        settle();
        let list: Option<Vec<Visit>> = fs::read(index(&dir)).ok().and_then(|data| serde_json::from_slice(&data).ok());
        // 列表读不出来时不清理，免得把还有用的文件删掉
        if let Some(list) = &list {
            let (dir, kept) = (dir.clone(), list.iter().filter(|v| v.size.is_some()).map(|v| v.key.to_string()).collect());
            drop(later(move || sweep(&dir, &kept)));
        }
        let mut visits = list.unwrap_or_default();
        for visit in &mut visits {
            visit.id = id_of(&visit.path).unwrap_or_default();
        }
        Self { dir, visits }
    }

    pub fn get(&self, key: usize) -> Option<&Visit> {
        self.visits.iter().find(|v| v.key == key)
    }

    /// 记下一次请求，超过上限就清掉最早的。`secrets` 是不能写进文件的值。
    pub fn add(&mut self, id: usize, path: &str, environment: &str, endpoint: &Endpoint, result: Result<&Outcome, &String>, secrets: &[String]) -> oneshot::Receiver<io::Result<()>> {
        let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as usize);
        let key = self.visits.first().map_or(now, |v| now.max(v.key + 1));
        let content = result.ok().map(|o| o.response.body.clone());
        let reply = result.map_err(|message| hide(message, secrets)).map(|o| Reply {
            sent: hide_sent(&o.sent, secrets),
            reason: o.response.reason.clone(),
            headers: o.response.headers.clone(),
            timing: o.response.timing.clone(),
            checks: o.checks.clone(),
            extracted: o.extracted.clone(),
            hops: o.hops.iter().map(|hop| Hop { url: hide(&hop.url, secrets), ..hop.clone() }).collect(),
        });
        let data = serde_json::to_vec(&Detail { folder: endpoint.folder.clone(), endpoint: model::to_toml(endpoint), result: reply });
        let size = data.as_ref().map_or(0, Vec::len) + content.as_ref().map_or(0, |c| c.len());
        self.visits.insert(0, Visit { key, path: path.into(), environment: Some(environment.into()), name: endpoint.name.clone(), status: result.ok().map(|o| o.response.status), size: Some(size as u64), id });

        let mut old: Vec<usize> = self.visits.drain(MAX_VISITS.min(self.visits.len())..).map(|v| v.key).collect();
        let mut used = 0;
        for (ix, visit) in self.visits.iter_mut().enumerate() {
            used += visit.size.unwrap_or_default();
            // 最新的一条再大也留着
            if used > MAX_BYTES && ix > 0 && visit.size.take().is_some() {
                old.push(visit.key);
            }
        }
        let (dir, list) = (self.dir.clone(), serde_json::to_vec(&self.visits));
        later(move || {
            // 先腾出地方再写新的
            discard(&dir, &old)?;
            if let Some(content) = content {
                write_private(&body(&dir, key), &content)?;
            }
            write_private(&detail(&dir, key), &data?)?;
            write_private(&index(&dir), &list?)
        })
    }

    /// 事件流收完才知道一共用了多久，补到已经写好的那一条里；那一条删掉了就算了。
    pub fn retime(&self, key: usize, timing: Vec<(Phase, Duration)>) -> oneshot::Receiver<io::Result<()>> {
        let path = detail(&self.dir, key);
        later(move || {
            let Ok(data) = fs::read(&path) else { return Ok(()) };
            let mut detail: Detail = serde_json::from_slice(&data)?;
            if let Ok(reply) = &mut detail.result {
                reply.timing = timing;
            }
            write_private(&path, &serde_json::to_vec(&detail)?)
        })
    }

    /// 读出一条的内容。写死的密钥没有存，用 `secret` 补上。
    pub fn load(&self, visit: &Visit, secret: String) -> oneshot::Receiver<Loaded> {
        let (dir, key, status) = (self.dir.clone(), visit.key, visit.status);
        later(move || {
            let Detail { folder, endpoint, result } = serde_json::from_slice(&fs::read(detail(&dir, key))?)?;
            let endpoint = model::from_toml(&folder, &endpoint, || Some(secret)).map_err(io::Error::other)?;
            let reply = match result {
                Ok(reply) => reply,
                Err(message) => return Ok((endpoint, Err(message))),
            };
            let Reply { sent, reason, headers, timing, checks, extracted, hops } = reply;
            let response = Response { status: status.unwrap_or_default(), reason, headers, body: Content::open(&body(&dir, key))?, timing };
            Ok((endpoint, Ok(Outcome { sent, views: crate::response::views(&response), response, checks, extracted, hops })))
        })
    }

    fn save(&self, old: Vec<usize>) -> oneshot::Receiver<io::Result<()>> {
        let (dir, list) = (self.dir.clone(), serde_json::to_vec(&self.visits));
        later(move || write_private(&index(&dir), &list?).and(discard(&dir, &old)))
    }

    /// 接口删掉了，它的记录也不留。
    pub fn forget(&mut self, id: usize) -> Option<oneshot::Receiver<io::Result<()>>> {
        let old: Vec<usize> = self.visits.iter().filter(|v| v.id == id).map(|v| v.key).collect();
        self.visits.retain(|v| v.id != id);
        (!old.is_empty()).then(|| self.save(old))
    }

    /// 接口改名或换了分组，文件也换了地方，跟着改过来。
    pub fn follow(&mut self, paths: &HashMap<usize, &str>) -> Option<oneshot::Receiver<io::Result<()>>> {
        let mut moved = false;
        for visit in &mut self.visits {
            if let Some(path) = paths.get(&visit.id).filter(|path| !path.is_empty() && **path != visit.path) {
                (visit.path, moved) = (path.to_string(), true);
            }
        }
        moved.then(|| self.save(vec![]))
    }

    /// 清空这个项目的历史记录。
    pub fn clear(&mut self) -> oneshot::Receiver<io::Result<()>> {
        self.visits.clear();
        let dir = self.dir.clone();
        later(move || gone(fs::remove_dir_all(dir)))
    }
}
