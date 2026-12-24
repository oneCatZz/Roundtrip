#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod demo;
mod http;

use app::{Roundtrip, SendRequest};
use gpui_kit::{
    component::{TitleBar, theme::Theme, theme::ThemeRegistry},
    *,
};

actions!([Quit]);

fn main() {
    let base = demo::start();
    gpui_kit::application().with_assets(gpui_kit::assets::Assets).run(move |cx| {
        gpui_kit::init(cx);
        ThemeRegistry::global_mut(cx)
            .load_themes_from_str(include_str!("../themes/roundtrip.json"))
            .expect("内置主题无效");
        app::apply_scheme("石墨", cx);
        Theme::sync_system_appearance(None, cx);

        #[cfg(target_os = "macos")]
        let (send, quit) = ("cmd-enter", "cmd-q");
        #[cfg(not(target_os = "macos"))]
        let (send, quit) = ("ctrl-enter", "ctrl-q");
        cx.bind_keys([KeyBinding::new(send, SendRequest, None), KeyBinding::new(quit, Quit, None)]);
        cx.on_action(|_: &Quit, cx| cx.quit());
        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();

        let options = WindowOptions {
            window_bounds: Some(WindowBounds::centered(None, size(px(1240.), px(780.)), cx)),
            window_min_size: Some(size(px(820.), px(520.))),
            ..TitleBar::window_options()
        };
        gpui_kit::open_window(options, cx, move |window, cx| {
            window.set_window_title("Roundtrip");
            cx.new(|cx| Roundtrip::new(base, window, cx))
        })
        .detach_and_log_err(cx);
        cx.activate(true);
    });
}
