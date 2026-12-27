//! 更新：向 GitHub 查有没有比自己新的发布版；用户点了才下载，核对签名后，再点一次才重启安装。
//! 不是用安装包装的、所在文件夹不能写，或者发布版没有签名时，交给浏览器下载。

use crate::{
    app::{Page, Roundtrip},
    body::Content,
    http::{self, Request, Stop},
    i18n::{t, tf, tr},
    model::Endpoint,
    net::{self, Net},
    settings::section,
    shell::toast_with,
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use gpui_kit::{
    component::{
        button::{Button, ButtonVariants as _},
        checkbox::Checkbox,
        *,
    },
    prelude::FluentBuilder as _,
    *,
};
use ring::{digest, signature};
use serde_json::Value;
use std::{
    path::PathBuf,
    sync::{Arc, atomic::Ordering},
    time::Duration,
};

const VERSION: &str = env!("CARGO_PKG_VERSION");
/// 发布流程建的都是预发布，`releases/latest` 不包括它们，所以读列表自己比。
const LIST: &str = "https://api.github.com/repos/oneCatZz/Roundtrip/releases?per_page=20";
/// 只打开这个地址下面的链接。
const HOME: &str = "https://github.com/oneCatZz/Roundtrip/releases/";
/// 这个平台的安装包以什么结尾，和 `release.yml` 里的文件名对应。
const PACKAGE: &str = if cfg!(windows) {
    "windows-x64-setup.exe"
} else if cfg!(target_arch = "aarch64") {
    "macos-arm64.dmg"
} else {
    "macos-x64.dmg"
};
/// 发布流程算好的校验值，和它的签名。文件名里有版本号，所以旧的安装包也冒充不了新版。
const SUMS: &str = "SHA256SUMS.txt";
const SIGNATURE: &str = "SHA256SUMS.txt.sig";
/// 更新专用的公钥，由 `scripts/create-update-key.sh` 生成；还没生成时是空的。
const KEY: &str = include_str!("../assets/update-key.pem");
const UNTRUSTED: &str = "安装包没有通过签名校验，没有安装";
const NO_PLACE: &str = "Roundtrip 所在的文件夹不能直接更新";

#[derive(Clone)]
pub struct Release {
    pub version: String,
    /// 安装包。
    package: String,
    size: u64,
    /// 校验值和签名的地址；以前的发布版没有签名。
    proof: Option<(String, String)>,
    /// 介绍这个版本的网页。
    page: String,
    /// 能不能在应用里更新；不能就用浏览器下载。
    direct: bool,
}

impl Release {
    pub fn progress(&self, stop: &Stop) -> String {
        format!("{}%", (stop.received.load(Ordering::Relaxed) * 100 / self.size.max(1)).min(100))
    }
}

#[derive(Default)]
pub enum Update {
    #[default]
    Unknown,
    Checking,
    Latest,
    Found(Release),
    Downloading(Release, Arc<Stop>),
    /// 下载好、核对过的安装包，等用户点重启。
    Ready(Release, Content),
    Installing,
    /// 找到了新版本，但是没下载成或没装上。
    Stuck(Release, String),
    Failed(String),
}

/// `v1.2.3` 或 `1.2.3`；别的写法不认。
fn number(text: &str) -> Option<[u64; 3]> {
    let mut parts = text.strip_prefix('v').unwrap_or(text).split('.').map(|part| part.parse().ok());
    let found = [parts.next()??, parts.next()??, parts.next()??];
    parts.next().is_none().then_some(found)
}

/// 列表里比现在新、并且有这个平台安装包的最高版本。
fn newest(list: &Value) -> Option<Release> {
    let link = |value: &Value| value.as_str().filter(|url| url.starts_with(HOME)).map(str::to_string);
    let found = list.as_array()?.iter().filter(|release| release["draft"] != true).filter_map(|release| {
        let version = number(release["tag_name"].as_str()?)?;
        let assets = release["assets"].as_array()?;
        let package = assets.iter().find(|asset| asset["name"].as_str().is_some_and(|name| name.ends_with(PACKAGE)))?;
        let other = |name: &str| assets.iter().find(|asset| asset["name"] == name).and_then(|asset| link(&asset["browser_download_url"]));
        let [a, b, c] = version;
        let found = Release {
            version: format!("{a}.{b}.{c}"),
            package: link(&package["browser_download_url"])?,
            size: package["size"].as_u64().unwrap_or_default(),
            proof: other(SUMS).zip(other(SIGNATURE)),
            page: link(&release["html_url"])?,
            direct: false,
        };
        Some((version, found))
    });
    found.filter(|(version, _)| Some(*version) > number(VERSION)).max_by_key(|(version, _)| *version).map(|(_, release)| release)
}

fn look(net: &Net) -> Result<Option<Release>, String> {
    #[cfg(windows)]
    std::fs::remove_dir_all(setup_folder()).ok();
    let request = Request { method: "GET".into(), url: LIST.into(), headers: vec![("Accept".into(), "application/vnd.github+json".into())], ..Default::default() };
    let response = http::exchange(&request, net, &Stop::default())?.response;
    if response.status != 200 {
        return Err(format!("GitHub 返回 {}", response.status));
    }
    let list: Value = serde_json::from_slice(&response.body).map_err(|_| "看不懂 GitHub 返回的内容")?;
    Ok(newest(&list).map(|release| Release { direct: release.proof.is_some() && public_key().is_some() && place().is_some(), ..release }))
}

/// PEM 里是 P-256 公钥：26 字节固定的开头，后面 65 字节是公钥本身。
fn public_key() -> Option<Vec<u8>> {
    let text: String = KEY.lines().map(str::trim).filter(|line| !line.starts_with("-----")).collect();
    let der = STANDARD.decode(text).ok()?;
    (der.len() == 91).then(|| der[26..].to_vec())
}

fn fetch(url: &str, net: &Net, stop: &Stop) -> Result<Content, String> {
    let request = Request { method: "GET".into(), url: url.into(), ..Default::default() };
    let response = http::exchange(&request, net, stop)?.response;
    if response.status == 200 { Ok(response.body) } else { Err(format!("GitHub 返回 {}", response.status)) }
}

/// 先核对校验值的签名，再下载安装包，核对它的校验值。
fn download(release: &Release, net: &Net, stop: &Stop) -> Result<Content, String> {
    let (key, (sums, proof)) = public_key().zip(release.proof.as_ref()).ok_or(UNTRUSTED)?;
    let (sums, proof) = (fetch(sums, net, stop)?, fetch(proof, net, stop)?);
    signature::UnparsedPublicKey::new(&signature::ECDSA_P256_SHA256_ASN1, key).verify(&sums, &proof).map_err(|_| UNTRUSTED)?;
    let name = format!("Roundtrip-{}-{PACKAGE}", release.version);
    let sums = String::from_utf8_lossy(&sums);
    let expected = sums.lines().filter_map(|line| line.split_once("  ")).find(|(_, file)| *file == name).ok_or(UNTRUSTED)?.0;
    stop.received.store(0, Ordering::Relaxed);
    let package = fetch(&release.package, net, stop)?;
    let actual: String = digest::digest(&digest::SHA256, &package).as_ref().iter().map(|byte| format!("{byte:02x}")).collect();
    if actual == expected { Ok(package) } else { Err(UNTRUSTED.into()) }
}

// ---- 安装 ----

/// 正在运行的 `Roundtrip.app`；直接从 dmg 里运行，或者所在文件夹不能写时为空。
#[cfg(target_os = "macos")]
fn place() -> Option<PathBuf> {
    let app = std::env::current_exe().ok()?.ancestors().nth(3)?.to_path_buf();
    (app.extension()? == "app" && tempfile::tempdir_in(app.parent()?).is_ok()).then_some(app)
}

/// 正在运行的程序；旁边没有卸载程序的，不是用安装包装的。
#[cfg(windows)]
fn place() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    exe.with_file_name("unins000.exe").exists().then_some(exe)
}

#[cfg(not(any(target_os = "macos", windows)))]
fn place() -> Option<PathBuf> {
    None
}

/// 换上新版，旧版先挪到旁边，换不上就挪回来。成功后要马上退出：等这个进程结束，就会打开新版、删掉旧版。
#[cfg(target_os = "macos")]
fn install(package: &[u8]) -> Result<(), String> {
    use std::{
        fs,
        process::{Command, Stdio},
    };
    const HDIUTIL: &str = "/usr/bin/hdiutil";
    const REOPEN: &str = r#"while kill -0 "$1" 2>/dev/null; do sleep 0.2; done
/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister -f "$3"
open "$3"
rm -rf "$2""#;
    let run = |command: &mut Command| match command.stdin(Stdio::null()).output() {
        Ok(output) if output.status.success() => Ok(()),
        Ok(output) => Err(String::from_utf8_lossy(&output.stderr).trim().to_string()),
        Err(error) => Err(error.to_string()),
    };
    let unwritten = |error: std::io::Error| format!("写不进 Roundtrip 所在的文件夹：{error}");

    let app = place().ok_or(NO_PLACE)?;
    // 和应用放在同一个文件夹里，替换时只要改名
    let stage = tempfile::Builder::new().prefix(".roundtrip-update-").tempdir_in(app.parent().ok_or(NO_PLACE)?).map_err(unwritten)?;
    let [image, mount, fresh, old] = ["update.dmg", "mount", "Roundtrip.app", "previous.app"].map(|name| stage.path().join(name));
    fs::write(&image, package).and_then(|()| fs::create_dir(&mount)).map_err(unwritten)?;
    run(Command::new(HDIUTIL).args(["attach", "-readonly", "-nobrowse", "-noautoopen", "-mountpoint"]).arg(&mount).arg(&image)).map_err(|e| format!("打不开安装包：{e}"))?;
    let copied = run(Command::new("/usr/bin/ditto").arg(mount.join("Roundtrip.app")).arg(&fresh));
    run(Command::new(HDIUTIL).args(["detach", "-force"]).arg(&mount)).ok();
    copied.map_err(|e| format!("复制新版本失败：{e}"))?;
    run(Command::new("/usr/bin/codesign").args(["--verify", "--strict"]).arg(&fresh)).map_err(|e| format!("新版本不完整：{e}"))?;

    let blocked = |error: std::io::Error| format!("没能换上新版本：{error}");
    fs::rename(&app, &old).map_err(blocked)?;
    if let Err(error) = fs::rename(&fresh, &app) {
        if fs::rename(&old, &app).is_err() {
            // 旧版还在临时文件夹里，不能跟着删掉
            return Err(format!("没能换上新版本，旧版本在 {}", stage.keep().join("previous.app").display()));
        }
        return Err(blocked(error));
    }
    let stage = stage.keep();
    let reopen = Command::new("/bin/sh").args(["-c", REOPEN, "sh", &std::process::id().to_string()]).args([&stage, &app]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn();
    reopen.map(drop).map_err(|_| "新版本已经装好，请退出后重新打开".into())
}

/// 安装程序放在这里，下次检查更新时删掉。
#[cfg(windows)]
fn setup_folder() -> PathBuf {
    std::env::temp_dir().join("roundtrip-update")
}

/// 启动安装程序。成功后要马上退出：它等这个进程结束才开始装，装完或者没装成都会再打开应用，见 `installer.iss`。
#[cfg(windows)]
fn install(package: &[u8]) -> Result<(), String> {
    use std::{fs, process::Command};
    let exe = place().ok_or(NO_PLACE)?;
    let folder = setup_folder();
    let setup = folder.join("setup.exe");
    fs::remove_dir_all(&folder).ok();
    fs::create_dir_all(&folder).and_then(|()| fs::write(&setup, package)).map_err(|e| format!("写临时文件失败：{e}"))?;
    let started = Command::new(&setup)
        .args(["/VERYSILENT", "/SUPPRESSMSGBOXES", "/NORESTART"])
        .arg(format!("/WAITPID={}", std::process::id()))
        .arg(format!("/RELAUNCH={}", exe.display()))
        .spawn();
    started.map(drop).map_err(|e| format!("打不开安装包：{e}"))
}

#[cfg(not(any(target_os = "macos", windows)))]
fn install(_: &[u8]) -> Result<(), String> {
    Err(NO_PLACE.into())
}

impl Roundtrip {
    /// 用一样的代理，但不带项目的 Cookie；项目里关掉的证书检查在这里也照样检查。
    fn update_network(&self, cx: &App) -> impl FnOnce() -> Result<Net, String> + Send + use<> {
        let network = self.network(&Endpoint::default(), cx);
        move || Ok(Net { tls: net::tls(false, "")?, timeout: Some(net::TIMEOUT), jar: None, ..network()? })
    }

    /// 在后台检查；有新版本时弹出提示。
    pub fn check_update(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.update, Update::Checking) {
            return;
        }
        self.update = Update::Checking;
        cx.notify();
        let network = self.update_network(cx);
        let work = cx.background_spawn(async move { look(&network()?) });
        cx.spawn_in(window, async move |this, cx| {
            let result = work.await;
            this.update_in(cx, |this, window, cx| {
                this.update = match result {
                    Ok(Some(release)) => {
                        let (title, view) = (tf("有新版本 {}", &[&release.version]), cx.weak_entity());
                        let click = move |_: &ClickEvent, window: &mut Window, cx: &mut App| drop(view.update(cx, |this, cx| this.get_update(window, cx)));
                        window.push_notification(toast_with(notification::NotificationType::Info, title, Some(t("点击下载"))).on_click(click), cx);
                        Update::Found(release)
                    }
                    Ok(None) => Update::Latest,
                    Err(why) => Update::Failed(why),
                };
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// 下载找到的新版本；不能在应用里更新的，用浏览器下载。
    pub fn get_update(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Update::Found(release) | Update::Stuck(release, _)) = &self.update else { return };
        if !release.direct {
            return cx.open_url(&release.package);
        }
        let (release, stop) = (release.clone(), Arc::new(Stop::default()));
        self.update = Update::Downloading(release.clone(), stop.clone());
        cx.notify();
        let network = self.update_network(cx);
        let work = cx.background_spawn({
            let (release, stop) = (release.clone(), stop.clone());
            async move { download(&release, &network()?, &stop) }
        });
        // 取消以后可能又重新下载，只认自己这一次
        let current = |this: &Self, stop: &Arc<Stop>| matches!(&this.update, Update::Downloading(_, now) if Arc::ptr_eq(now, stop));
        let ticking = stop.clone();
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(200)).await;
                let going = this.update(cx, |this, cx| {
                    cx.notify();
                    current(this, &ticking)
                });
                if !going.unwrap_or(false) {
                    break;
                }
            }
        })
        .detach();
        cx.spawn_in(window, async move |this, cx| {
            let result = work.await;
            this.update_in(cx, |this, window, cx| {
                if !current(this, &stop) {
                    return;
                }
                this.update = match result {
                    Ok(package) => {
                        let (title, view) = (tf("新版本 {} 已下载好", &[&release.version]), cx.weak_entity());
                        let click = move |_: &ClickEvent, window: &mut Window, cx: &mut App| drop(view.update(cx, |this, cx| this.install_update(window, cx)));
                        window.push_notification(toast_with(notification::NotificationType::Success, title, Some(t("点击重启并安装"))).on_click(click), cx);
                        Update::Ready(release, package)
                    }
                    Err(why) => Update::Stuck(release, why),
                };
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn cancel_update(&mut self, cx: &mut Context<Self>) {
        if let Update::Downloading(release, stop) = &self.update {
            stop.cancel();
            self.update = Update::Found(release.clone());
            cx.notify();
        }
    }

    /// 装上下载好的新版本，然后退出；新版本会自己打开。没保存的改动在退出时照常保存。
    pub fn install_update(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        let Update::Ready(release, package) = &self.update else { return };
        let (release, package) = (release.clone(), package.clone());
        self.update = Update::Installing;
        cx.notify();
        let work = cx.background_spawn(async move { install(&package) });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            this.update(cx, |this, cx| match result {
                Ok(()) => cx.quit(),
                Err(why) => {
                    this.update = Update::Stuck(release, why);
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// 打开设置页，更新的进度和出错原因在那里。
    pub fn show_update(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.go(Page::Settings, cx);
    }

    /// 设置页里的“版本”一节。
    pub fn version_section(&self, cx: &mut Context<Self>) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        let checking = matches!(self.update, Update::Checking);
        let (status, color): (SharedString, _) = match &self.update {
            Update::Unknown => ("".into(), muted),
            Update::Checking => (t("正在检查"), muted),
            Update::Latest => (t("已经是最新版本"), muted),
            Update::Found(release) => (tf("有新版本 {}", &[&release.version]).into(), cx.theme().link),
            Update::Downloading(release, stop) => (tf("正在下载 {}", &[&release.progress(stop)]).into(), muted),
            Update::Ready(release, _) => (tf("新版本 {} 已下载好", &[&release.version]).into(), cx.theme().link),
            Update::Installing => (t("正在安装"), muted),
            Update::Stuck(_, why) => (tf("更新失败：{}", &[&tr(why)]).into(), cx.theme().red),
            Update::Failed(why) => (tf("检查失败：{}", &[&tr(why)]).into(), cx.theme().red),
        };
        let link = |id: &'static str, label: &'static str, url: &str| {
            let url = url.to_string();
            Button::new(id).outline().small().label(t(label)).on_click(move |_, _, cx| cx.open_url(&url))
        };
        let get = |label: &'static str| Button::new("get-update").primary().small().label(t(label)).on_click(cx.listener(|this, _, window, cx| this.get_update(window, cx)));
        let action = match &self.update {
            Update::Found(release) => h_flex().gap_2().child(get("下载新版本")).child(link("update-notes", "更新说明", &release.page)),
            Update::Downloading(..) => h_flex().child(Button::new("cancel-update").outline().small().label(t("取消")).on_click(cx.listener(|this, _, _, cx| this.cancel_update(cx)))),
            Update::Ready(release, _) => h_flex()
                .gap_2()
                .child(Button::new("install-update").primary().small().label(t("重启并安装")).on_click(cx.listener(|this, _, window, cx| this.install_update(window, cx))))
                .child(link("update-notes", "更新说明", &release.page)),
            Update::Installing => h_flex(),
            Update::Stuck(release, _) => h_flex().gap_2().child(get("重试")).child(link("browser-update", "在浏览器里下载", &release.package)).child(link("update-notes", "更新说明", &release.page)),
            _ => h_flex().child(Button::new("check-update").outline().small().label(t("检查更新")).disabled(checking).on_click(cx.listener(|this, _, window, cx| this.check_update(window, cx)))),
        };
        section(
            t("版本"),
            v_flex()
                .gap_3()
                .child(h_flex().min_h(rems(1.5)).gap_3().child(format!("Roundtrip {VERSION}")).when(!status.is_empty(), |e| e.child(div().min_w_0().text_color(color).child(status))))
                .child(action)
                .child(h_flex().child(Checkbox::new("auto-update").label(t("启动时自动检查")).checked(self.settings.check_updates).on_change(cx.listener(|this, on, _, cx| {
                    this.settings.check_updates = *on;
                    this.touch(cx);
                }))))
                .child(div().text_color(muted).child(t("只向 GitHub 查询和下载，不上传你的数据。点了才会下载，核对签名后重启安装，设置和请求都会保留；不能直接更新时改用浏览器下载。"))),
            cx,
        )
        .into_any_element()
    }
}
