//! 配色和字体。内置配色是 GPUI Kit 官方仓库的主题文件；自定义配色在 OKLCH 空间里推导，保证对比度。

use crate::store::{FontPrefs, Mode, Settings};
use gpui_kit::{
    component::theme::{Theme, ThemeColor, ThemeConfig, ThemeMode, ThemeSet},
    *,
};
use serde_json::{Value, json};
use std::rc::Rc;

pub const CUSTOM: &str = "自定义";

macro_rules! theme_files {
    ($($name:literal),+ $(,)?) => { [$(include_str!(concat!("../assets/themes/", $name, ".json"))),+] };
}

/// 按这个顺序出现在设置里。
const FILES: [&str; 22] = theme_files![
    "default", "macos-classic", "adventure", "alduin", "asciinema", "aurora", "ayu",
    "catppuccin", "everforest", "fahrenheit", "flexoki", "gruvbox", "harper", "hybrid",
    "jellybeans", "kibble", "mellifluous", "molokai", "solarized", "spaceduck", "tokyonight",
    "twilight",
];

struct Preset {
    config: ThemeConfig,
    swatch: [Hsla; 4],
}

thread_local! {
    // 程序运行期间一直要用，所以不释放
    static PRESETS: &'static [Preset] = {
        let sets = FILES.iter().map(|text| serde_json::from_str::<ThemeSet>(text).expect("主题文件有误"));
        let list: Vec<Preset> = sets.flat_map(|set| set.themes).map(|config| Preset { swatch: sample(&config), config }).collect();
        Box::leak(list.into_boxed_slice())
    };
}

fn presets() -> &'static [Preset] {
    PRESETS.with(|list| *list)
}

fn preset(name: &str, dark: bool) -> Option<&'static Preset> {
    presets().iter().find(|p| p.config.mode.is_dark() == dark && &*p.config.name == name)
}

/// 某种明暗下可以选的配色名称。
pub fn names(dark: bool) -> impl Iterator<Item = &'static str> {
    presets().iter().filter(move |p| p.config.mode.is_dark() == dark).map(|p| -> &'static str { &p.config.name }).chain([CUSTOM])
}

pub fn code_names(dark: bool) -> impl Iterator<Item = &'static str> {
    presets().iter().filter(move |p| p.config.mode.is_dark() == dark && p.config.highlight.is_some())
        .map(|p| -> &'static str { &p.config.name })
}

/// 认不出的配色名换成默认的，比如以前版本的内置配色。
pub fn normalize(settings: &mut Settings) {
    let fresh = Settings::default();
    if !names(false).any(|name| name == settings.light) {
        settings.light = fresh.light;
    }
    if !names(true).any(|name| name == settings.dark) {
        settings.dark = fresh.dark;
    }
    for (ix, name) in settings.code_themes.iter_mut().enumerate() {
        if !name.is_empty() && !code_names(ix == 1).any(|item| item == name.as_str()) {
            name.clear();
        }
    }
}

fn oklch(l: f64, c: f64, h: f64) -> String {
    let (x, y) = (c * h.to_radians().cos(), c * h.to_radians().sin());
    let cube = |v: f64| v * v * v;
    let (a, b, d) = (cube(l + 0.3963377774 * x + 0.2158037573 * y), cube(l - 0.1055613458 * x - 0.0638541728 * y), cube(l - 0.0894841775 * x - 1.291485548 * y));
    let rgb = [4.0767416621 * a - 3.3077115913 * b + 0.2309699292 * d, -1.2684380046 * a + 2.6097574011 * b - 0.3413193965 * d, -0.0041960863 * a - 0.7034186147 * b + 1.707614701 * d];
    rgb.iter().fold("#".into(), |out, v| {
        let v = v.clamp(0., 1.);
        let v = if v <= 0.0031308 { 12.92 * v } else { 1.055 * v.powf(1. / 2.4) - 0.055 };
        format!("{out}{:02x}", (v * 255.).round() as u8)
    })
}

/// 颜色的浓度和色相；写错的颜色按中性灰处理。
fn chroma_hue(hex: &str) -> (f64, f64) {
    let channel = |i: usize| hex.get(i..i + 2).and_then(|h| u8::from_str_radix(h, 16).ok()).unwrap_or(128) as f64 / 255.;
    let linear = |v: f64| if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) };
    let (r, g, b) = (linear(channel(1)), linear(channel(3)), linear(channel(5)));
    let l = (0.4122214708 * r + 0.5363325363 * g + 0.0514459929 * b).cbrt();
    let m = (0.2119034982 * r + 0.6806995451 * g + 0.1073969566 * b).cbrt();
    let s = (0.0883024619 * r + 0.2817188376 * g + 0.6299787005 * b).cbrt();
    let (x, y) = (1.9779984951 * l - 2.428592205 * m + 0.4505937099 * s, 0.0259040371 * l + 0.7827717662 * m - 0.808675766 * s);
    (x.hypot(y), y.atan2(x).to_degrees().rem_euclid(360.))
}

/// 设置页上的小样：底面、面板、按钮、强调色。
pub fn swatch(settings: &Settings, name: &str, dark: bool) -> [Hsla; 4] {
    preset(name, dark).map_or_else(|| sample(&parse(custom(settings, dark))), |p| p.swatch)
}

/// 主题文件可以省略一些颜色，套用一遍才知道实际的值。
fn sample(config: &ThemeConfig) -> [Hsla; 4] {
    let base = if config.mode.is_dark() { ThemeColor::dark() } else { ThemeColor::light() };
    let mut theme = Theme::from(&*base);
    theme.apply_config(&Rc::new(config.clone()));
    [theme.sidebar, theme.background, theme.primary, theme.link]
}

fn parse(config: Value) -> ThemeConfig {
    serde_json::from_value(config).expect("主题字段有误")
}

/// 点缀用的颜色：主色够鲜艳就用主色，黑白灰的配色改用链接色或蓝色。
pub fn accent(theme: &Theme) -> Hsla {
    let vivid = |c: &Hsla| c.s * (1. - (2. * c.l - 1.).abs()) > 0.25;
    [theme.primary, theme.link].into_iter().find(vivid).unwrap_or(theme.blue)
}

/// 标签、导航和请求列表里选中项的底色，三处看起来一样。
pub fn selected(theme: &Theme) -> Hsla {
    theme.sidebar.blend(theme.list_active)
}

fn luminance(color: Hsla) -> f32 {
    let c = Rgba::from(color);
    let linear = |v: f32| if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) };
    0.2126 * linear(c.r) + 0.7152 * linear(c.g) + 0.0722 * linear(c.b)
}

/// 小字用的颜色：色相不变，和底色分不清时往深（浅色主题）或往亮（深色主题）调。
pub fn legible(color: Hsla, ground: Hsla, dark: bool) -> Hsla {
    let base = luminance(ground);
    let mut out = color;
    for _ in 0..50 {
        let own = luminance(out);
        if (own.max(base) + 0.05) / (own.min(base) + 0.05) >= 4.5 {
            break;
        }
        out.l = (out.l + if dark { 0.02 } else { -0.02 }).clamp(0., 1.);
    }
    out
}

pub fn hex(text: &str) -> Hsla {
    Rgba::try_from(text).map(Hsla::from).unwrap_or(gpui_kit::black())
}

/// 自定义配色：由强调色、底色和浓度推导出整套颜色。
fn custom(settings: &Settings, dark: bool) -> Value {
    let seed = &settings.custom;
    let ((ac, ah), (_, h), c) = (chroma_hue(&seed.accent), chroma_hue(&seed.base), seed.strength.clamp(0., 40.) as f64 / 1000.);
    let pick = |light: f64, night: f64| if dark { night } else { light };
    let tone = |light: f64, night: f64, k: f64| oklch(if dark { night } else { light }, c * if dark { 1. } else { k }, h);
    let (shell, win, field, pop) = (tone(0.947, 0.19, 1.), tone(0.995, 0.246, 0.25), tone(0.972, 0.212, 0.6), tone(1., 0.305, 0.));
    let (fg, dim) = (oklch(pick(0.24, 0.93), c, h), oklch(pick(0.495, 0.735), c, h));
    let veil = |light: f64, night: f64| format!("{}{:02x}", oklch(pick(0.24, 0.95), c, h), (pick(light, night) * 255.).round() as u8);
    let (line, hover, sel) = (veil(0.1, 0.09), veil(0.055, 0.07), veil(0.09, 0.12));
    let accent = oklch(pick(0.49, 0.77), ac * pick(1., 0.75), ah);
    let level = pick(0.47, 0.8);
    let button = |light: f64, night: f64| oklch(level + pick(light, night), ac * pick(1., 0.75), ah);
    let on = if dark { oklch(0.2, ac * 0.2, ah) } else { "#ffffff".into() };
    let [ok, bad, warn, vio, tea] = if dark { ["#74cc9c", "#f58f85", "#e0b06c", "#bda6e6", "#79c3ce"] } else { ["#1b7048", "#b5342b", "#8f5610", "#6a4a9c", "#1b6673"] };
    let clear = format!("{win}00");
    json!({
        "name": CUSTOM, "mode": if dark { "dark" } else { "light" },
        "colors": {
            "background": win, "foreground": fg, "border": line, "input.border": line, "ring": accent, "caret": fg, "selection.background": format!("{accent}40"),
            "muted.background": field, "muted.foreground": dim, "accent.background": hover, "accent.foreground": fg, "popover.background": pop, "popover.foreground": fg,
            "primary.background": button(0., 0.), "primary.hover.background": button(0.06, -0.05), "primary.active.background": button(0.1, -0.1), "primary.foreground": on,
            "secondary.background": field, "secondary.hover.background": sel, "secondary.active.background": sel, "secondary.foreground": fg,
            "title_bar.background": shell, "title_bar.border": shell, "sidebar.background": shell, "sidebar.border": shell, "sidebar.foreground": fg, "sidebar.accent.background": sel, "sidebar.accent.foreground": fg,
            "list.background": clear, "list.hover.background": hover, "list.active.background": sel, "list.active.border": clear, "list.even.background": clear,
            "table.background": clear, "table.head.background": win, "table.head.foreground": dim, "table.even.background": clear, "table.hover.background": hover, "table.row.border": line,
            "tab.background": clear, "tab.foreground": dim, "tab.active.background": pop, "tab.active.foreground": fg, "tab_bar.background": clear, "tab_bar.segmented.background": tone(0.93, 0.165, 1.),
            "link": accent, "link.hover": accent, "link.active": accent, "scrollbar.background": clear, "scrollbar.thumb.background": sel, "scrollbar.thumb.hover.background": format!("{dim}80"),
            "slider.background": accent, "slider.thumb.background": pop, "switch.background": sel,
            "success.background": ok, "danger.background": bad, "warning.background": warn, "info.background": accent, "drag.border": accent,
            "base.green": ok, "base.red": bad, "base.yellow": warn, "base.magenta": vio, "base.cyan": tea, "base.blue": accent
        },
        "highlight": {
            "editor.background": win, "editor.foreground": fg, "editor.line_number": format!("{dim}a6"), "editor.active_line_number": dim, "editor.active_line.background": hover,
            "syntax": { "property": { "color": accent }, "string": { "color": ok }, "number": { "color": warn }, "boolean": { "color": vio }, "constant": { "color": vio }, "punctuation": { "color": dim } }
        }
    })
}

/// 设置里没有指定时用的系统字体。
fn default_family(code: bool) -> &'static str {
    match (code, cfg!(target_os = "macos"), cfg!(windows)) {
        (false, ..) => ".SystemUIFont",
        (true, true, _) => "Menlo",
        (true, _, true) => "Consolas",
        _ => "DejaVu Sans Mono",
    }
}

/// 主字体没装时，按顺序换成第一个装了的回退字体；其余的用来补缺字。
pub fn font(prefs: &FontPrefs, code: bool, ligatures: bool, installed: &[String]) -> Font {
    let has = |name: &str| installed.iter().any(|f| f.eq_ignore_ascii_case(name));
    let family = if prefs.main.is_empty() {
        default_family(code)
    } else {
        std::iter::once(&prefs.main).chain(&prefs.fallbacks).find(|f| has(f)).map_or(default_family(code), String::as_str)
    };
    let mut font = gpui_kit::font(family.to_string());
    let rest: Vec<String> = prefs.fallbacks.iter().filter(|f| *f != family && has(f)).cloned().collect();
    if !rest.is_empty() {
        font.fallbacks = Some(FontFallbacks::from_fonts(rest));
    }
    if code && !ligatures {
        font.features = FontFeatures::disable_ligatures();
    }
    font
}

pub fn apply(settings: &Settings, installed: &[String], cx: &mut App) {
    let build = |name: &str, dark: bool| {
        let mut config = preset(name, dark).map_or_else(|| parse(custom(settings, dark)), |p| p.config.clone());
        // 只替换语法颜色，编辑区背景、选区和行号仍跟随界面。
        let code = &settings.code_themes[dark as usize];
        if let Some(style) = preset(code, dark).and_then(|p| p.config.highlight.as_ref()) {
            config.highlight.get_or_insert_with(Default::default).syntax = style.syntax.clone();
        }
        // 组件默认用 0.875rem，换算后正好是设置的字号
        (config.font_size, config.mono_font_size) = (Some(settings.ui.size / 0.875), Some(settings.code.size));
        config.font_family = Some(font(&settings.ui, false, true, installed).family);
        config.mono_font_family = Some(font(&settings.code, true, true, installed).family);
        (config.radius, config.radius_lg) = (Some(8), Some(12));
        // 选中项统一用中性灰，不带色相，请求方法的彩色标记放上去才不会变脏
        config.colors.list_active = Some(if dark { "#ffffff21" } else { "#00000017" }.into());
        // 行号那一列用编辑器自己的底色，和面板不一样就会露出一条
        let ground = sample(&config)[1];
        if let Some(style) = &mut config.highlight {
            style.editor_background = Some(ground);
        }
        Rc::new(config)
    };
    let (light, dark) = (build(&settings.light, false), build(&settings.dark, true));
    let theme = Theme::global_mut(cx);
    theme.light_theme = light;
    theme.dark_theme = dark;
    // 右上角是发送按钮，提示放右下角
    theme.notification.placement = Anchor::BottomRight;
    // 输入框获得焦点时只把边框变色，外面不再加一圈粗边
    theme.focus_ring = false;
    match settings.mode {
        Mode::System => Theme::sync_system_appearance(None, cx),
        Mode::Light => Theme::change(ThemeMode::Light, None, cx),
        Mode::Dark => Theme::change(ThemeMode::Dark, None, cx),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test; // gpui 也导出了一个 test

    fn luminance(hex: &str) -> f64 {
        let c = |i: usize| {
            let v = u8::from_str_radix(&hex[i..i + 2], 16).unwrap() as f64 / 255.;
            if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
        };
        0.2126 * c(1) + 0.7152 * c(3) + 0.0722 * c(5)
    }

    #[test]
    fn text_stays_readable_with_custom_colors() {
        let mut settings = Settings::default();
        for (accent, base, strength) in [("#ffe000", "#00ff00", 40.), ("#000000", "#ff0000", 40.), ("#00c2a8", "x", 0.)] {
            settings.custom = crate::store::Custom { accent: accent.into(), base: base.into(), strength };
            for dark in [false, true] {
                let config = custom(&settings, dark);
                let color = |key: &str| config["colors"][key].as_str().unwrap().to_string();
                for (text, ground, least) in [("foreground", "background", 7.), ("muted.foreground", "sidebar.background", 4.5), ("link", "background", 4.), ("primary.foreground", "primary.background", 4.5)] {
                    let (a, b) = (luminance(&color(text)), luminance(&color(ground)));
                    let ratio = (a.max(b) + 0.05) / (a.min(b) + 0.05);
                    assert!(ratio >= least, "dark={dark} {text}: {ratio:.2} ({accent})");
                }
                serde_json::from_value::<ThemeConfig>(config).unwrap();
            }
        }
    }

    #[test]
    fn missing_fonts_fall_back_in_order() {
        let installed = ["Consolas".to_string(), "Noto Sans SC".into()];
        let prefs = FontPrefs { main: "Nope".into(), fallbacks: vec!["Menlo".into(), "Consolas".into(), "Noto Sans SC".into()], size: 13. };
        let font = font(&prefs, true, false, &installed);
        assert_eq!(font.family.as_ref(), "Consolas");
        assert_eq!(font.fallbacks.unwrap().fallback_list(), ["Noto Sans SC"]);
    }
}
