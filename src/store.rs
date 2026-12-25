//! 工作区：集合文件夹、环境文件和本机设置。

use crate::{
    model::{self, Endpoint, Vars, is_literal_secret, is_secret},
    secrets::Secrets,
};
use serde::{Deserialize, Serialize};
use std::{
    fs, io,
    path::{Path, PathBuf},
};

// ---- 本机设置 ----

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    #[default]
    System,
    Light,
    Dark,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Lang {
    Zh,
    En,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct FontPrefs {
    /// 空表示系统默认。
    pub main: String,
    pub fallbacks: Vec<String>,
    pub size: f32,
}

impl Default for FontPrefs {
    fn default() -> Self {
        Self { main: String::new(), fallbacks: vec![], size: 13. }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Custom {
    pub accent: String,
    pub base: String,
    /// 0 到 40，底色带多少颜色。
    pub strength: f32,
}

impl Default for Custom {
    fn default() -> Self {
        Self { accent: "#7a5c1e".into(), base: "#7c7a5c".into(), strength: 12. }
    }
}

/// 一个项目就是一个集合文件夹，请求和环境各自独立；另外记住上次离开时的样子。
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Project {
    pub name: String,
    pub path: PathBuf,
    pub env: String,
    pub open: Vec<String>,
    pub current: String,
    pub collapsed: Vec<String>,
    /// 不检查服务端的证书。
    pub insecure: bool,
    /// 另外信任的证书文件，空表示没有。
    pub ca: String,
    /// 不保存也不带 Cookie。
    pub no_cookies: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProxyMode {
    #[default]
    System,
    Manual,
    Off,
}

/// 所有项目共用的网络设置。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Network {
    pub proxy: ProxyMode,
    pub address: String,
    /// 密码在系统钥匙串里。
    pub user: String,
    /// 不走代理的地址，用逗号分开；只用于手动代理。
    pub skip: String,
    /// 超时秒数，0 表示一直等。
    pub timeout: u64,
}

impl Default for Network {
    fn default() -> Self {
        Self { proxy: ProxyMode::System, address: String::new(), user: String::new(), skip: "localhost, 127.*, ::1".into(), timeout: crate::net::TIMEOUT.as_secs() }
    }
}

/// 代理密码在钥匙串里的名字。
pub const PROXY_KEY: &str = "proxy|password";

/// 窗口上次的位置和大小；最大化时记的是还原以后的。
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Frame {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    pub maximized: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub lang: Lang,
    pub mode: Mode,
    pub light: String,
    pub dark: String,
    pub custom: Custom,
    pub ui: FontPrefs,
    pub code: FontPrefs,
    pub ligatures: bool,
    pub window: Option<Frame>,
    pub network: Network,
    /// 启动时检查有没有新版本。
    pub check_updates: bool,
    pub projects: Vec<Project>,
    /// 当前项目的文件夹。下面几项也是当前项目的，切走时才存进 `projects`。
    pub workspace: PathBuf,
    pub env: String,
    pub sidebar: bool,
    /// 打开的接口，相对集合文件夹的路径。
    pub open: Vec<String>,
    pub current: String,
    /// 收起的分组。
    pub collapsed: Vec<String>,
}

impl Default for Settings {
    fn default() -> Self {
        let list = |names: &[&str]| names.iter().map(|n| n.to_string()).collect();
        Self {
            lang: Lang::Zh,
            mode: Mode::System,
            light: "Default Light".into(),
            dark: "Default Dark".into(),
            custom: Custom::default(),
            ui: FontPrefs { fallbacks: list(&["PingFang SC", "Microsoft YaHei UI", "Noto Sans SC"]), ..Default::default() },
            code: FontPrefs { fallbacks: list(&["Menlo", "Consolas", "Noto Sans SC"]), ..Default::default() },
            ligatures: true,
            window: None,
            network: Network::default(),
            check_updates: true,
            projects: vec![],
            workspace: dirs::home_dir().unwrap_or_default().join("Roundtrip"),
            env: String::new(),
            sidebar: true,
            open: vec![],
            current: String::new(),
            collapsed: vec![],
        }
    }
}

fn config_dir() -> PathBuf {
    match std::env::var_os("ROUNDTRIP_CONFIG") {
        Some(dir) => PathBuf::from(dir),
        None => dirs::config_dir().unwrap_or_default().join("Roundtrip"),
    }
}

fn settings_path() -> PathBuf {
    config_dir().join("settings.json")
}

/// Cookie 和历史记录里有登录凭证，不能进 Git，所以不放在项目文件夹里；用路径算出名字，免得同名的项目混在一起。
fn private_name(root: &Path) -> String {
    let hash = root.to_string_lossy().bytes().fold(0xcbf29ce484222325u64, |hash, b| (hash ^ b as u64).wrapping_mul(0x100000001b3));
    let stem = file_name(&root.file_name().unwrap_or_default().to_string_lossy());
    format!("{stem}-{hash:016x}")
}

/// 一个项目的 Cookie 放在哪里。
pub fn cookie_path(root: &Path) -> PathBuf {
    config_dir().join("cookies").join(private_name(root) + ".json")
}

/// 一个项目的历史记录放在哪个文件夹。
pub fn history_path(root: &Path) -> PathBuf {
    config_dir().join("history").join(private_name(root))
}

impl Settings {
    pub fn load() -> Self {
        let mut this: Self = fs::read_to_string(settings_path()).ok().and_then(|text| serde_json::from_str(&text).ok()).unwrap_or_default();
        // 以前的版本没有项目，原来的文件夹就是第一个
        this.stash();
        this
    }

    /// 当前项目在列表里的位置。
    pub fn project_index(&self) -> usize {
        self.projects.iter().position(|p| p.path == self.workspace).unwrap_or(0)
    }

    pub fn project(&self) -> Option<&Project> {
        self.projects.get(self.project_index())
    }

    pub fn project_mut(&mut self) -> Option<&mut Project> {
        let ix = self.project_index();
        self.projects.get_mut(ix)
    }

    /// 找到这个文件夹对应的项目，没有就用文件夹名加一个。
    fn enroll(&mut self, path: &Path) -> usize {
        if let Some(ix) = self.projects.iter().position(|p| p.path == path) {
            return ix;
        }
        let base = path.file_name().map_or_else(|| path.display().to_string(), |name| name.to_string_lossy().into_owned());
        let mut name = base.clone();
        let mut n = 2;
        while self.projects.iter().any(|p| p.name == name) {
            name = format!("{base} {n}");
            n += 1;
        }
        self.projects.push(Project { name, path: path.into(), ..Default::default() });
        self.projects.len() - 1
    }

    /// 把当前项目的状态存进列表。
    fn stash(&mut self) {
        let path = self.workspace.clone();
        let ix = self.enroll(&path);
        let project = &mut self.projects[ix];
        project.env = self.env.clone();
        project.open = self.open.clone();
        project.current = self.current.clone();
        project.collapsed = self.collapsed.clone();
    }

    /// 换到另一个项目，不在列表里就加上。
    pub fn switch(&mut self, path: &Path) {
        self.stash();
        let ix = self.enroll(path);
        let project = self.projects[ix].clone();
        self.workspace = project.path;
        self.env = project.env;
        self.open = project.open;
        self.current = project.current;
        self.collapsed = project.collapsed;
    }

    /// 新项目放在默认文件夹的 `projects` 里；已经有的文件夹不会拿来用。
    pub fn new_project_path(&self, name: &str) -> PathBuf {
        let (dir, stem) = (Self::default().workspace.join("projects"), file_name(name));
        let mut path = dir.join(&stem);
        let mut n = 2;
        while path.exists() || self.projects.iter().any(|p| p.path == path) {
            path = dir.join(format!("{stem} {n}"));
            n += 1;
        }
        path
    }

    pub fn save(&self) -> io::Result<()> {
        write(&settings_path(), &serde_json::to_string_pretty(self)?)
    }
}

/// 先写临时文件再换名，中途断电也不会留下半个文件。
fn write(path: &Path, text: &str) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let temp = path.with_extension("tmp~");
    fs::write(&temp, text)?;
    fs::rename(&temp, path)
}

// ---- 集合 ----

pub struct Saved {
    pub id: usize,
    /// 相对集合文件夹，统一用 `/`；还没落盘时为空。
    pub path: String,
    pub endpoint: Endpoint,
    text: String,
}

pub struct Env {
    pub name: String,
    pub vars: Vars,
}

impl Env {
    /// 没有任何环境时用的空环境。
    pub fn blank() -> Self {
        Self { name: crate::i18n::t("默认").to_string(), vars: Vars::new() }
    }
}

pub struct Workspace {
    pub root: PathBuf,
    pub endpoints: Vec<Saved>,
    pub envs: Vec<Env>,
    pub secrets: Secrets,
    /// 读不懂的文件和原因；不会去动它们。
    pub broken: Vec<(String, String)>,
    next: usize,
}

#[derive(Default, Serialize, Deserialize)]
struct EnvFile {
    #[serde(default)]
    env: Vec<EnvTable>,
}

#[derive(Serialize, Deserialize)]
struct EnvTable {
    name: String,
    /// 只列名字，值在系统钥匙串里。
    #[serde(default)]
    secrets: Vec<String>,
    /// 变量的顺序；不写就是 vars 在前、secrets 在后。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    order: Vec<String>,
    #[serde(default)]
    vars: Vars,
}

/// 文件名里不能出现的字符换成下划线，也避开 Windows 的保留名。
pub fn file_name(name: &str) -> String {
    let mut out: String = name.trim().chars().map(|c| if c.is_control() || "/\\:*?\"<>|".contains(c) { '_' } else { c }).take(80).collect();
    out = out.trim_end_matches(['.', ' ']).trim_start_matches('.').to_string();
    let stem = out.split('.').next().unwrap_or_default().to_uppercase();
    let reserved = ["CON", "PRN", "AUX", "NUL"].contains(&stem.as_str()) || (stem.len() == 4 && (stem.starts_with("COM") || stem.starts_with("LPT")) && stem.as_bytes()[3].is_ascii_digit());
    if out.is_empty() || reserved { format!("_{out}") } else { out }
}

impl Workspace {
    pub fn empty(root: &Path) -> Self {
        Self { root: root.into(), endpoints: vec![], envs: vec![], secrets: Secrets::default(), broken: vec![], next: 0 }
    }

    pub fn open(root: &Path) -> Self {
        let mut this = Self::empty(root);
        let mut files = vec![];
        collect(&root.join("collections"), "", 0, &mut files);
        for path in files {
            let folder = path.rsplit_once('/').map_or("", |(f, _)| f).to_string();
            let read = fs::read_to_string(this.full(&path)).map_err(|e| e.to_string());
            let secrets = &mut this.secrets;
            let key = auth_key(root, &path);
            match read.and_then(|text| Ok((model::from_toml(&folder, &text, || secrets.get(&key))?, text))) {
                Ok((endpoint, text)) => {
                    this.push(endpoint, path, text);
                }
                Err(error) => this.broken.push((path, error)),
            };
        }
        this.endpoints.sort_by(|a, b| (&a.endpoint.folder, a.endpoint.order, &a.endpoint.name).cmp(&(&b.endpoint.folder, b.endpoint.order, &b.endpoint.name)));
        this.load_envs();
        this
    }

    fn full(&self, path: &str) -> PathBuf {
        path.split('/').fold(self.root.join("collections"), |p, part| p.join(part))
    }

    fn push(&mut self, endpoint: Endpoint, path: String, text: String) -> usize {
        self.next += 1;
        self.endpoints.push(Saved { id: self.next, path, endpoint, text });
        self.next
    }

    /// 加一个新接口，返回它的编号；保存之后才有文件。
    pub fn add(&mut self, mut endpoint: Endpoint) -> usize {
        endpoint.order = self.endpoints.iter().filter(|e| e.endpoint.folder == endpoint.folder).map(|e| e.endpoint.order + 1).max().unwrap_or(0);
        self.push(endpoint, String::new(), String::new())
    }

    pub fn get(&self, id: usize) -> Option<&Endpoint> {
        self.endpoints.iter().find(|e| e.id == id).map(|e| &e.endpoint)
    }

    pub fn get_mut(&mut self, id: usize) -> Option<&mut Endpoint> {
        self.endpoints.iter_mut().find(|e| e.id == id).map(|e| &mut e.endpoint)
    }

    pub fn path_of(&self, id: usize) -> &str {
        self.endpoints.iter().find(|e| e.id == id).map_or("", |e| &e.path)
    }

    pub fn folders(&self) -> Vec<String> {
        let all: std::collections::BTreeSet<_> = self.endpoints.iter().map(|e| e.endpoint.folder.clone()).collect();
        all.into_iter().collect()
    }

    /// 名称或分组变了就换文件；内容没变就不碰磁盘。
    pub fn save(&mut self, id: usize) -> io::Result<()> {
        let Some(ix) = self.endpoints.iter().position(|e| e.id == id) else { return Ok(()) };
        let endpoint = self.endpoints[ix].endpoint.clone();
        let old = self.endpoints[ix].path.clone();
        let folder = endpoint.folder.split('/').filter(|p| !p.trim().is_empty()).map(file_name).collect::<Vec<_>>().join("/");
        let stem = file_name(&endpoint.name);
        let join = |name: String| if folder.is_empty() { name } else { format!("{folder}/{name}") };
        let mut path = join(format!("{stem}.toml"));
        let mut n = 2;
        // 不区分大小写的系统上，只改大小写也算同一个文件
        while path.to_lowercase() != old.to_lowercase() && (self.full(&path).exists() || self.endpoints.iter().any(|e| e.path.to_lowercase() == path.to_lowercase())) {
            path = join(format!("{stem} {n}.toml"));
            if path == old {
                break;
            }
            n += 1;
        }
        let text = model::to_toml(&endpoint);
        if path != old || text != self.endpoints[ix].text {
            write(&self.full(&path), &text)?;
        }
        let secret = if is_literal_secret(&endpoint.auth.secret) { endpoint.auth.secret.as_str() } else { "" };
        self.secrets.set(&auth_key(&self.root, &path), secret);
        if !old.is_empty() && path != old {
            if path.to_lowercase() != old.to_lowercase() {
                fs::remove_file(self.full(&old)).ok();
                self.prune(&old);
            }
            self.secrets.set(&auth_key(&self.root, &old), "");
        }
        let saved = &mut self.endpoints[ix];
        (saved.path, saved.text) = (path, text);
        Ok(())
    }

    pub fn remove(&mut self, id: usize) -> io::Result<()> {
        let Some(ix) = self.endpoints.iter().position(|e| e.id == id) else { return Ok(()) };
        let path = self.endpoints[ix].path.clone();
        if !path.is_empty() {
            match fs::remove_file(self.full(&path)) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
                _ => {}
            }
            self.secrets.set(&auth_key(&self.root, &path), "");
            self.prune(&path);
        }
        self.endpoints.remove(ix);
        Ok(())
    }

    /// 删掉空了的分组文件夹；里面还有别的东西时系统会拒绝删除。
    fn prune(&self, path: &str) {
        if let Some((folder, _)) = path.rsplit_once('/') {
            fs::remove_dir(self.full(folder)).ok();
        }
    }

    // ---- 环境 ----

    fn env_path(&self) -> PathBuf {
        self.root.join("environments.toml")
    }

    fn load_envs(&mut self) {
        let Ok(text) = fs::read_to_string(self.env_path()) else { return };
        let file: EnvFile = match toml::from_str(&text) {
            Ok(file) => file,
            Err(e) => {
                self.broken.push(("environments.toml".into(), e.message().into()));
                return;
            }
        };
        for table in file.env {
            let mut vars = table.vars;
            for name in table.secrets {
                let value = self.secrets.get(&env_key(&self.root, &table.name, &name)).unwrap_or_default();
                vars.insert(name, value);
            }
            if !table.order.is_empty() {
                vars.sort_by_cached_key(|name, _| table.order.iter().position(|o| o == name).unwrap_or(usize::MAX));
            }
            self.envs.push(Env { name: table.name, vars });
        }
    }

    pub fn save_envs(&mut self) -> io::Result<()> {
        if self.broken.iter().any(|(path, _)| path == "environments.toml") {
            return Err(io::Error::other("environments.toml 有语法错误，先修好它才能保存"));
        }
        let mut file = EnvFile::default();
        for env in &self.envs {
            let (secret, open): (Vec<_>, Vec<_>) = env.vars.iter().partition(|(name, _)| is_secret(name));
            for (name, value) in &secret {
                self.secrets.set(&env_key(&self.root, &env.name, name), value);
            }
            let plain = open.iter().chain(&secret).map(|(name, _)| *name).eq(env.vars.keys());
            file.env.push(EnvTable {
                name: env.name.clone(),
                order: if plain { vec![] } else { env.vars.keys().cloned().collect() },
                secrets: secret.into_iter().map(|(name, _)| name.clone()).collect(),
                vars: open.into_iter().map(|(k, v)| (k.clone(), v.clone())).collect(),
            });
        }
        let text = toml::to_string_pretty(&file).map_err(io::Error::other)?;
        if fs::read_to_string(self.env_path()).is_ok_and(|old| old == text) {
            return Ok(());
        }
        write(&self.env_path(), &text)
    }

    /// 删除或改名之前，把这个环境的密钥从钥匙串里清掉。
    pub fn clear_env_secrets(&mut self, ix: usize) {
        let Some(env) = self.envs.get(ix) else { return };
        let keys: Vec<String> = env.vars.keys().filter(|name| is_secret(name)).map(|name| env_key(&self.root, &env.name, name)).collect();
        for key in keys {
            self.secrets.set(&key, "");
        }
    }

    /// 在所有环境里给变量改名；密钥按变量名存放，旧的要清掉。
    pub fn rename_var(&mut self, old: &str, new: &str) {
        for env in &mut self.envs {
            if let Some(value) = env.vars.shift_remove(old) {
                env.vars.insert(new.into(), value);
                self.secrets.set(&env_key(&self.root, &env.name, old), "");
            }
        }
    }

    pub fn forget_var(&mut self, name: &str) {
        for env in &mut self.envs {
            env.vars.shift_remove(name);
            self.secrets.set(&env_key(&self.root, &env.name, name), "");
        }
    }
}

fn auth_key(root: &Path, path: &str) -> String {
    format!("{}|auth|{path}", root.display())
}

fn env_key(root: &Path, env: &str, name: &str) -> String {
    format!("{}|env|{env}|{name}", root.display())
}

fn collect(dir: &Path, prefix: &str, depth: usize, out: &mut Vec<String>) {
    let Ok(entries) = fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let Ok(name) = entry.file_name().into_string() else { continue };
        let Ok(kind) = entry.file_type() else { continue };
        let path = format!("{prefix}{name}");
        if name.starts_with('.') {
            continue;
        }
        if kind.is_dir() && depth < 8 {
            collect(&entry.path(), &format!("{path}/"), depth + 1, out);
        } else if kind.is_file() && name.ends_with(".toml") {
            out.push(path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Temp(PathBuf);
    impl Temp {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("roundtrip-{name}-{}", std::process::id()));
            fs::remove_dir_all(&dir).ok();
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }
    impl Drop for Temp {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.0).ok();
        }
    }

    fn endpoint(folder: &str, name: &str) -> Endpoint {
        Endpoint { folder: folder.into(), name: name.into(), method: "GET".into(), url: "{{base}}/".into(), ..Default::default() }
    }

    #[test]
    fn save_rename_and_reload() {
        let dir = Temp::new("save");
        let mut w = Workspace::open(&dir.0);
        let a = w.add(endpoint("订单", "列表"));
        let b = w.add(endpoint("订单", "列表"));
        w.save(a).unwrap();
        w.save(b).unwrap();
        assert_eq!((w.path_of(a), w.path_of(b)), ("订单/列表.toml", "订单/列表 2.toml"));
        w.save(b).unwrap();
        assert_eq!(w.path_of(b), "订单/列表 2.toml", "重复保存不能换名字");

        w.get_mut(a).unwrap().name = "a/b: ?".into();
        w.get_mut(a).unwrap().folder = "../外面".into();
        w.save(a).unwrap();
        assert_eq!(w.path_of(a), "_/外面/a_b_ _.toml");
        assert!(!dir.0.join("collections/订单/列表.toml").exists());

        w.remove(b).unwrap();
        assert!(!dir.0.join("collections/订单").exists(), "空分组要清掉");
        let again = Workspace::open(&dir.0);
        assert_eq!(again.endpoints.len(), 1);
        assert_eq!(again.endpoints[0].endpoint.name, "a/b: ?");
    }

    #[test]
    fn broken_files_are_kept() {
        let dir = Temp::new("broken");
        fs::create_dir_all(dir.0.join("collections")).unwrap();
        let path = dir.0.join("collections/坏的.toml");
        fs::write(&path, "name = ").unwrap();
        let mut w = Workspace::open(&dir.0);
        assert_eq!((w.endpoints.len(), w.broken.len()), (0, 1));
        let id = w.add(endpoint("", "坏的"));
        w.save(id).unwrap();
        assert_eq!(fs::read_to_string(path).unwrap(), "name = ", "不能覆盖读不懂的文件");
    }

    #[test]
    fn secrets_never_reach_the_env_file() {
        let dir = Temp::new("env");
        let mut w = Workspace::open(&dir.0);
        w.envs.push(Env { name: "开发".into(), vars: Vars::from([("base".into(), "http://a".into()), ("token".into(), "s3cret".into())]) });
        w.save_envs().unwrap();
        let text = fs::read_to_string(dir.0.join("environments.toml")).unwrap();
        assert!(text.contains("http://a") && text.contains("token") && !text.contains("s3cret"));
        assert!(Workspace::open(&dir.0).envs[0].vars.contains_key("token"));
        w.forget_var("token");
    }

    #[test]
    fn names() {
        assert_eq!((file_name("con"), file_name("..x. "), file_name("  "), file_name("com1.a")), ("_con".into(), "x".into(), "_".into(), "_com1.a".into()));
    }
}
