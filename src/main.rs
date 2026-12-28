#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
#![recursion_limit = "256"]

mod app;
mod automation;
mod body;
mod codegen;
mod cookies;
#[cfg(test)]
mod demo;
mod foreign;
mod funcs;
mod hints;
mod history;
mod http;
mod i18n;
mod import;
mod lines;
mod model;
mod net;
mod oauth;
mod pages;
mod projects;
mod report;
mod request;
mod response;
mod secrets;
mod settings;
mod shell;
mod sse;
mod store;
mod theme;
#[cfg(windows)]
mod tray;
mod update;

use app::Roundtrip;
use gpui_kit::{component::TitleBar, *};

actions!([Quit]);

// 组件自带的图标以外，这里用到的几个
gpui_kit::assets::icon_assets!(ExtraIcons, [ArrowRightLeft, CheckCheck, Braces, RotateCcwClock, Import, Languages, Pencil, Download, PanelLeft, Search, Plus, Settings2, Play, Palette, Send, Cookie, Plug, Unplug, WandSparkles]);

struct AppAssets;

impl AssetSource for AppAssets {
    fn load(&self, path: &str) -> Result<Option<std::borrow::Cow<'static, [u8]>>> {
        match ExtraIcons.load(path)? {
            Some(icon) => Ok(Some(icon)),
            None => gpui_kit::assets::Assets.load(path),
        }
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        gpui_kit::assets::Assets.list(path)
    }
}

/// 照上次的位置和大小打开。那个显示器不在了，或者放不下了，就保留大小放到中间。
fn placement(last: Option<store::Frame>, cx: &App) -> (WindowBounds, Option<DisplayId>) {
    let Some(last) = last else { return (WindowBounds::centered(None, size(px(1240.), px(780.)), cx), None) };
    let mut bounds = Bounds { origin: point(px(last.x), px(last.y)), size: size(px(last.width), px(last.height)) };
    let display = cx.displays().into_iter().find(|d| d.bounds().contains(&bounds.center()));
    let id = display.as_ref().map(|d| d.id());
    let fits = display.is_some_and(|d| {
        let room = d.visible_bounds().size;
        bounds.size.width <= room.width && bounds.size.height <= room.height
    });
    if !fits {
        bounds = Bounds::centered(id, bounds.size, cx);
    }
    (if last.maximized { WindowBounds::Maximized(bounds) } else { WindowBounds::Windowed(bounds) }, id)
}

fn main() {
    // 单独指定了配置目录的，算另一份，可以同时开
    #[cfg(windows)]
    if std::env::var_os("ROUNDTRIP_CONFIG").is_none() && tray::reveal_running() {
        return;
    }
    gpui_kit::application().with_assets(AppAssets).run(move |cx| {
        // 优先级相同时后注册的优先，所以要赶在组件库前面，输入框自己的粘贴才不会被抢走
        cx.bind_keys([bind("v", app::PasteCurl)]);
        gpui_kit::init(cx);
        let mut settings = store::Settings::load();
        theme::normalize(&mut settings);
        i18n::set(settings.lang);
        let fonts = cx.text_system().all_font_names();
        theme::apply(&settings, &fonts, cx);

        fn bind(key: &str, action: impl Action) -> KeyBinding {
            let key = format!("{}-{key}", if cfg!(target_os = "macos") { "cmd" } else { "ctrl" });
            KeyBinding::new(&*key.leak(), action, None)
        }
        cx.bind_keys([
            bind("enter", app::SendRequest),
            bind("k", app::OpenPalette),
            bind("n", app::NewRequest),
            bind("w", app::CloseTab),
            bind("f", app::FindInResponse),
            bind(",", app::OpenSettings),
            bind("q", Quit),
        ]);
        cx.on_action(|_: &Quit, cx| cx.quit());
        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();

        let (bounds, display_id) = placement(settings.window, cx);
        let options = WindowOptions {
            window_bounds: Some(bounds),
            display_id,
            window_min_size: Some(size(px(820.), px(520.))),
            // 标题栏比组件默认的高，红绿灯要往下挪才和旁边的按钮对齐
            titlebar: Some(TitlebarOptions { traffic_light_position: Some(point(px(13.), px(14.))), ..TitleBar::title_bar_options() }),
            ..TitleBar::window_options()
        };
        gpui_kit::open_window(options, cx, move |window, cx| {
            window.set_window_title("Roundtrip");
            #[cfg(windows)]
            tray::install(window, cx);
            cx.new(|cx| Roundtrip::new(settings, fonts, window, cx))
        })
        .detach_and_log_err(cx);
        cx.activate(true);
    });
}
