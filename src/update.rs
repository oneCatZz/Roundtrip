//! 检查更新：向 GitHub 查有没有比自己新的发布版。只查询，不自动安装；下载交给浏览器。

use crate::{
    app::Roundtrip,
    http::{self, Request, Stop},
    i18n::{t, tf, tr},
    model::Endpoint,
    net::{self, Net},
    settings::section,
    shell::toast_with,
};
use gpui_kit::{
    component::{
        button::{Button, ButtonVariants as _},
        checkbox::Checkbox,
        *,
    },
    prelude::FluentBuilder as _,
    *,
};
use serde_json::Value;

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

#[derive(Clone)]
pub struct Release {
    pub version: String,
    /// 安装包。
    pub package: String,
    /// 介绍这个版本的网页。
    page: String,
}

#[derive(Default)]
pub enum Update {
    #[default]
    Unknown,
    Checking,
    Latest,
    Found(Release),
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
        let package = release["assets"].as_array()?.iter().find(|asset| asset["name"].as_str().is_some_and(|name| name.ends_with(PACKAGE)))?;
        let [a, b, c] = version;
        Some((version, Release { version: format!("{a}.{b}.{c}"), package: link(&package["browser_download_url"])?, page: link(&release["html_url"])? }))
    });
    found.filter(|(version, _)| Some(*version) > number(VERSION)).max_by_key(|(version, _)| *version).map(|(_, release)| release)
}

fn look(net: &Net) -> Result<Option<Release>, String> {
    let request = Request { method: "GET".into(), url: LIST.into(), headers: vec![("Accept".into(), "application/vnd.github+json".into())], ..Default::default() };
    let response = http::exchange(&request, net, &Stop::default())?.response;
    if response.status != 200 {
        return Err(format!("GitHub 返回 {}", response.status));
    }
    let list: Value = serde_json::from_slice(&response.body).map_err(|_| "看不懂 GitHub 返回的内容")?;
    Ok(newest(&list))
}

impl Roundtrip {
    /// 在后台检查；有新版本时弹出提示。
    pub fn check_update(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.update, Update::Checking) {
            return;
        }
        self.update = Update::Checking;
        cx.notify();
        let network = self.network(&Endpoint::default(), cx);
        // 用一样的代理，但不带项目的 Cookie；项目里关掉的证书检查在这里也照样检查
        let work = cx.background_spawn(async move { look(&Net { tls: net::tls(false, "")?, timeout: Some(net::TIMEOUT), jar: None, ..network()? }) });
        cx.spawn_in(window, async move |this, cx| {
            let result = work.await;
            this.update_in(cx, |this, window, cx| {
                this.update = match result {
                    Ok(Some(release)) => {
                        let (title, url) = (tf("有新版本 {}", &[&release.version]), release.package.clone());
                        window.push_notification(toast_with(notification::NotificationType::Info, title, Some(t("点击下载"))).on_click(move |_, _, cx| cx.open_url(&url)), cx);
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

    /// 设置页里的“版本”一节。
    pub fn version_section(&self, cx: &mut Context<Self>) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        let checking = matches!(self.update, Update::Checking);
        let (status, color): (SharedString, _) = match &self.update {
            Update::Unknown => ("".into(), muted),
            Update::Checking => (t("正在检查"), muted),
            Update::Latest => (t("已经是最新版本"), muted),
            Update::Found(release) => (tf("有新版本 {}", &[&release.version]).into(), cx.theme().link),
            Update::Failed(why) => (tf("检查失败：{}", &[&tr(why)]).into(), cx.theme().red),
        };
        let action = match &self.update {
            Update::Found(release) => {
                let (package, page) = (release.package.clone(), release.page.clone());
                h_flex()
                    .gap_2()
                    .child(Button::new("get-update").primary().small().label(t("下载新版本")).on_click(move |_, _, cx| cx.open_url(&package)))
                    .child(Button::new("update-notes").outline().small().label(t("更新说明")).on_click(move |_, _, cx| cx.open_url(&page)))
            }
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
                .child(div().text_color(muted).child(t("只向 GitHub 查询版本号，不上传你的数据。新版本在浏览器里下载，手动安装，设置和请求都会保留。"))),
            cx,
        )
        .into_any_element()
    }
}
