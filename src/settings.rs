//! 设置页：语言、明暗、配色、字体和集合文件夹。

use crate::{
    app::*,
    i18n::{self, t},
    response::json_colors,
    shell::page_head,
    store::{FontPrefs, Lang, Mode, Settings},
    theme,
};
use gpui_kit::{
    component::{
        button::{Button, ButtonVariants as _},
        checkbox::Checkbox,
        color_picker::{ColorPicker, ColorPickerEvent, ColorPickerState},
        input::{Input, InputEvent, InputState},
        menu::{DropdownMenu as _, PopupMenuItem},
        slider::{Slider, SliderEvent, SliderState},
        tab::TabBar,
        *,
    },
    prelude::FluentBuilder as _,
    *,
};

/// 设置页里有自己状态的控件。
pub struct Prefs {
    accent: Entity<ColorPickerState>,
    base: Entity<ColorPickerState>,
    strength: Entity<SliderState>,
    main: [Entity<InputState>; 2],
    add: [Entity<InputState>; 2],
    size: [Entity<SliderState>; 2],
    _events: Vec<Subscription>,
}

const SUGGESTED: [&[&str]; 2] = [
    &["PingFang SC", "Hiragino Sans GB", "SF Pro Text", "Microsoft YaHei UI", "Segoe UI", "HarmonyOS Sans SC", "Noto Sans SC", "Noto Sans CJK SC", "Inter"],
    &["SF Mono", "Menlo", "Monaco", "Cascadia Code", "Consolas", "JetBrains Mono", "Fira Code", "IBM Plex Mono", "Sarasa Mono SC", "Maple Mono", "DejaVu Sans Mono", "Noto Sans SC"],
];

impl Prefs {
    pub fn new(settings: &Settings, window: &mut Window, cx: &mut Context<Roundtrip>) -> Self {
        let picker = |hex: &str, window: &mut Window, cx: &mut Context<Roundtrip>| {
            let color = theme::hex(hex);
            cx.new(|cx| ColorPickerState::new(window, cx).default_value(color))
        };
        let (accent, base) = (picker(&settings.custom.accent, window, cx), picker(&settings.custom.base, window, cx));
        let slider = |min: f32, max: f32, step: f32, value: f32, cx: &mut Context<Roundtrip>| cx.new(|_| SliderState::new().min(min).max(max).step(step).default_value(value));
        let strength = slider(0., 40., 1., settings.custom.strength, cx);
        let size = [slider(12., 16., 0.5, settings.ui.size, cx), slider(11., 18., 0.5, settings.code.size, cx)];
        let mut input = |text: &str, hint: &'static str| cx.new(|cx| InputState::new(window, cx).placeholder(t(hint)).default_value(text.to_string()));
        let main = [input(&settings.ui.main, "系统默认"), input(&settings.code.main, "系统默认")];
        let add = [input("", "添加字体名"), input("", "添加字体名")];

        let mut events = vec![
            cx.subscribe(&accent, |this, _, ColorPickerEvent::Change(color), cx| {
                if let Some(color) = color {
                    this.settings.custom.accent = hex_text(*color);
                    this.restyle(cx);
                }
            }),
            cx.subscribe(&base, |this, _, ColorPickerEvent::Change(color), cx| {
                if let Some(color) = color {
                    this.settings.custom.base = hex_text(*color);
                    this.restyle(cx);
                }
            }),
            cx.subscribe(&strength, |this, _, event: &SliderEvent, cx| {
                if let SliderEvent::Change(value) = event {
                    this.settings.custom.strength = value.start();
                    this.restyle(cx);
                }
            }),
        ];
        for ix in 0..2 {
            events.push(cx.subscribe(&size[ix], move |this, _, event: &SliderEvent, cx| {
                if let SliderEvent::Change(value) = event {
                    this.font_prefs(ix).size = value.start();
                    this.restyle(cx);
                }
            }));
            // 离开输入框或按回车才生效，输入到一半不换字体
            events.push(cx.subscribe_in(&main[ix], window, move |this, state, event, _, cx| {
                if matches!(event, InputEvent::Blur | InputEvent::PressEnter { .. }) {
                    let name = font_name(&state.read(cx).value());
                    if this.font_prefs(ix).main != name {
                        this.font_prefs(ix).main = name;
                        this.restyle(cx);
                    }
                }
            }));
            events.push(cx.subscribe_in(&add[ix], window, move |this, state, event, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    let name = font_name(&state.read(cx).value());
                    state.update(cx, |s, cx| s.set_value("", window, cx));
                    this.add_fallback(ix, name, cx);
                }
            }));
        }
        Self { accent, base, strength, main, add, size, _events: events }
    }
}

fn font_name(text: &str) -> String {
    text.trim().chars().filter(|c| !c.is_control()).take(80).collect()
}

fn hex_text(color: Hsla) -> String {
    let c = Rgba::from(color);
    let byte = |v: f32| (v.clamp(0., 1.) * 255.).round() as u8;
    format!("#{:02x}{:02x}{:02x}", byte(c.r), byte(c.g), byte(c.b))
}

impl Roundtrip {
    fn font_prefs(&mut self, ix: usize) -> &mut FontPrefs {
        if ix == 0 { &mut self.settings.ui } else { &mut self.settings.code }
    }

    /// 重新套用配色和字体，并保存。
    fn restyle(&mut self, cx: &mut Context<Self>) {
        theme::apply(&self.settings, &self.fonts, cx);
        self.touch(cx);
    }

    fn add_fallback(&mut self, ix: usize, name: String, cx: &mut Context<Self>) {
        let list = &mut self.font_prefs(ix).fallbacks;
        if !name.is_empty() && !list.contains(&name) {
            list.push(name);
            self.restyle(cx);
        }
    }

    pub fn set_scheme(&mut self, name: &str, dark: bool, cx: &mut Context<Self>) {
        if dark { self.settings.dark = name.into() } else { self.settings.light = name.into() }
        // 选了另一种明暗下的配色，就切过去看效果
        if dark != cx.theme().is_dark() {
            self.settings.mode = if dark { Mode::Dark } else { Mode::Light };
        }
        self.restyle(cx);
    }

    pub fn toggle_lang(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let lang = if self.settings.lang == Lang::Zh { Lang::En } else { Lang::Zh };
        self.set_lang(lang, window, cx);
    }

    fn set_lang(&mut self, lang: Lang, window: &mut Window, cx: &mut Context<Self>) {
        self.settings.lang = lang;
        i18n::set(lang);
        // 输入框的占位文字是创建时写进去的，要逐个换掉
        let hints = [(&self.filter, t("筛选")), (&self.url, t("输入地址，或粘贴 cURL")), (&self.new_var, t("变量名")), (&self.prefs.main[0], t("系统默认")), (&self.prefs.main[1], t("系统默认")), (&self.prefs.add[0], t("添加字体名")), (&self.prefs.add[1], t("添加字体名"))];
        for (state, hint) in hints {
            state.update(cx, |s, cx| s.set_placeholder(hint, window, cx));
        }
        self.store(cx);
        self.load(window, cx);
        self.refresh_tree(cx);
        self.touch(cx);
    }

    fn reset_prefs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let fresh = Settings::default();
        let old = std::mem::take(&mut self.settings);
        self.settings = Settings { light: fresh.light, dark: fresh.dark, mode: fresh.mode, custom: fresh.custom, ui: fresh.ui, code: fresh.code, ligatures: fresh.ligatures, ..old };
        self.prefs = Prefs::new(&self.settings, window, cx);
        self.restyle(cx);
    }

    fn choose_workspace(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions { files: false, directories: true, multiple: false, prompt: None });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = paths.await else { return };
            let Some(path) = paths.into_iter().next() else { return };
            this.update_in(cx, |this, window, cx| {
                this.flush(cx);
                this.settings.workspace = path;
                this.reopen(window, cx);
            })
            .ok();
        })
        .detach();
    }

    /// 重新读取文件夹，留在设置页。
    fn reopen(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.enter_workspace(window, cx);
        self.go(Page::Settings, cx);
        self.touch(cx);
    }

    pub fn settings_page(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let s = &self.settings;
        let langs = TabBar::new("lang").segmented().small().selected_index(s.lang as usize).children(["简体中文", "English"]).on_click(cx.listener(|this, ix: &usize, window, cx| this.set_lang([Lang::Zh, Lang::En][*ix], window, cx)));
        let modes = TabBar::new("mode").segmented().small().selected_index(s.mode as usize).children([t("跟随系统"), t("浅色"), t("深色")]).on_click(cx.listener(|this, ix: &usize, _, cx| {
            this.settings.mode = [Mode::System, Mode::Light, Mode::Dark][*ix];
            this.restyle(cx);
        }));
        let custom = s.light == theme::CUSTOM || s.dark == theme::CUSTOM;
        let (light, dark) = (self.swatches(false, cx).into_any_element(), self.swatches(true, cx).into_any_element());
        let (ui, code) = (self.font_editor(0, cx).into_any_element(), self.font_editor(1, cx).into_any_element());
        let sections = v_flex()
            .px_6()
            .pb_8()
            .max_w(px(900.))
            .child(section(t("语言"), h_flex().child(langs), cx))
            .child(section(t("深浅色"), h_flex().child(modes), cx))
            .child(section(t("浅色配色"), light, cx))
            .child(section(t("深色配色"), dark, cx))
            .when(custom, |e| {
                let label = |text: SharedString| div().text_color(muted).child(text);
                e.child(section(
                    t("自定义颜色"),
                    v_flex()
                        .gap_3()
                        .child(
                            h_flex()
                                .gap_3()
                                .child(label(t("强调色")))
                                .child(ColorPicker::new(&self.prefs.accent).small().accessibility_label(t("强调色")))
                                .child(label(t("底色")).ml_4())
                                .child(ColorPicker::new(&self.prefs.base).small().accessibility_label(t("底色")))
                                .child(label(t("底色浓度")).ml_4())
                                .child(div().w(px(140.)).child(Slider::new(&self.prefs.strength).accessibility_label(t("底色浓度")))),
                        )
                        .child(label(t("明暗会自动调整，保证文字看得清。"))),
                    cx,
                ))
            })
            .child(section(t("界面字体"), ui, cx))
            .child(section(t("代码字体"), code, cx))
            .child(section(
                t("集合文件夹"),
                v_flex()
                    .gap_3()
                    .child(div().text_color(muted).child(t("每个请求存成一个 TOML 文本文件，放进 Git 就能看差异、合并和回退。")))
                    .child(div().px_3().py_2().rounded(cx.theme().radius).bg(cx.theme().muted).font_family(cx.theme().mono_font_family.clone()).child(s.workspace.display().to_string()))
                    .child(
                        h_flex()
                            .gap_2()
                            .child(Button::new("choose-folder").outline().small().label(t("换一个文件夹")).on_click(cx.listener(|this, _, window, cx| this.choose_workspace(window, cx))))
                            .child(Button::new("reveal-folder").outline().small().label(t("打开文件夹")).on_click(cx.listener(|this, _, _, cx| cx.reveal_path(&this.ws.root.join("collections")))))
                            .child(Button::new("reload").outline().small().label(t("重新读取")).tooltip(t("在外面改过文件，比如 git pull 之后使用")).on_click(cx.listener(|this, _, window, cx| this.reopen(window, cx)))),
                    ),
                cx,
            ));
        v_flex()
            .size_full()
            .child(page_head(t("设置"), t("改动立即生效"), cx).child(Button::new("reset").outline().label(t("恢复默认外观")).on_click(cx.listener(|this, _, window, cx| this.reset_prefs(window, cx)))))
            .child(div().id("settings").flex_1().min_h_0().overflow_y_scroll().child(sections))
    }

    fn swatches(&self, dark: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let current = if dark { &self.settings.dark } else { &self.settings.light };
        h_flex().flex_wrap().gap_3().children(theme::names(dark).map(|name| {
            let [shell, window, button, accent] = theme::swatch(&self.settings, name, dark);
            let chosen = current == name;
            let line = cx.theme().border;
            let bar = |w: f32, h: f32, color: Hsla| div().w(px(w)).h(px(h)).rounded(px(2.)).bg(color);
            v_flex()
                .id(SharedString::from(format!("{name}-{dark}")))
                .role(Role::Button)
                .aria_label(format!("{} {}", if dark { t("深色配色") } else { t("浅色配色") }, t(name)))
                .gap_1()
                .w(px(112.))
                .cursor_pointer()
                .child(
                    div().p(px(2.)).rounded(px(11.)).border_2().border_color(if chosen { cx.theme().link } else { gpui_kit::transparent_black() }).child(
                        h_flex().h(px(62.)).items_stretch().rounded(px(7.)).overflow_hidden().border_1().border_color(line).bg(shell).child(v_flex().w(px(24.)).p(px(6.)).gap(px(4.)).children([0.35, 0.2, 0.2].map(|a| bar(12., 3., button.opacity(a))))).child(
                            v_flex().flex_1().mt(px(7.)).rounded_tl(px(5.)).bg(window).p(px(7.)).gap(px(5.)).child(bar(26., 10., button)).child(bar(42., 3., accent)).child(bar(30., 3., button.opacity(0.25))),
                        ),
                    ),
                )
                .child(div().px_1().when(chosen, |e| e.font_weight(FontWeight::SEMIBOLD)).child(t(name)))
                .on_click(cx.listener(move |this, _, _, cx| this.set_scheme(name, dark, cx)))
        }))
    }

    fn font_editor(&self, ix: usize, cx: &mut Context<Self>) -> impl IntoElement {
        let prefs = if ix == 0 { &self.settings.ui } else { &self.settings.code };
        let muted = cx.theme().muted_foreground;
        let has = |name: &str| self.fonts.iter().any(|f| f.eq_ignore_ascii_case(name));
        let label = |text: SharedString| div().w(px(72.)).flex_shrink_0().pt(px(5.)).text_color(muted).child(text);
        let menu = |id: &'static str, main: bool, cx: &mut Context<Self>| {
            let view = cx.entity();
            // 只列本机装了的
            let names: Vec<&'static str> = SUGGESTED[ix].iter().copied().filter(|n| has(n)).collect();
            Button::new((id, ix)).ghost().small().icon(IconName::ChevronDown).tooltip(t("本机可用的字体")).dropdown_menu(move |menu, _, _| {
                let pick = |name: &'static str, label: SharedString| {
                    let view = view.clone();
                    PopupMenuItem::new(label).on_click(move |_, window, cx| {
                        view.update(cx, |this, cx| {
                            if main {
                                this.font_prefs(ix).main = name.into();
                                this.prefs.main[ix].clone().update(cx, |s, cx| s.set_value(name, window, cx));
                                this.restyle(cx);
                            } else {
                                this.add_fallback(ix, name.into(), cx);
                            }
                        })
                    })
                };
                let menu = if main { menu.item(pick("", t("系统默认"))) } else { menu };
                names.iter().fold(menu, |menu, name| menu.item(pick(name, (*name).into())))
            })
        };
        let chips = prefs.fallbacks.iter().enumerate().map(|(at, name)| {
            let key = ix * 100 + at;
            h_flex()
                .h(px(28.))
                .pl_2()
                .pr_1()
                .gap(px(2.))
                .rounded(cx.theme().radius)
                .bg(cx.theme().muted)
                .child(name.clone())
                .when(!has(name), |e| e.child(div().ml_1().text_size(px(self.settings.ui.size - 1.)).text_color(muted).child(t("本机没有"))))
                .child(Button::new(("earlier", key)).ghost().xsmall().icon(IconName::ChevronLeft).disabled(at == 0).accessibility_label(i18n::tf("{} 提前一位", &[name])).on_click(cx.listener(move |this, _, _, cx| {
                    if at > 0 {
                        this.font_prefs(ix).fallbacks.swap(at - 1, at);
                        this.restyle(cx);
                    }
                })))
                .child(Button::new(("remove-font", key)).ghost().xsmall().icon(IconName::Close).accessibility_label(i18n::tf("移除 {}", &[name])).on_click(cx.listener(move |this, _, _, cx| {
                    if at < this.font_prefs(ix).fallbacks.len() {
                        this.font_prefs(ix).fallbacks.remove(at);
                        this.restyle(cx);
                    }
                })))
        });
        let chips: Vec<_> = chips.collect();
        let line = || h_flex().items_start().gap_3();
        let sample = div().px_3().py_2().rounded(cx.theme().radius).bg(cx.theme().muted);
        let sample = if ix == 0 {
            sample.child(div().text_size(px(17.)).font_weight(FontWeight::SEMIBOLD).child("一次往返 Roundtrip")).child("拿铁 ¥28，冷萃 ¥32。The quick brown fox, 0123456789")
        } else {
            let text = "{ \"name\": \"拿铁\", \"price\": 28, \"ok\": true }";
            sample.font(self.code_font(cx)).text_size(px(prefs.size)).child(StyledText::new(text).with_highlights(json_colors(text, cx))).child("0O 1lI  =>  !=  >=  ->")
        };
        v_flex()
            .gap_3()
            .child(
                line()
                    .child(label(t("主字体")))
                    .child(div().w(px(230.)).child(Input::new(&self.prefs.main[ix]).small().aria_label(t("主字体"))))
                    .child(menu("main-font", true, cx))
                    .when(!prefs.main.is_empty() && !has(&prefs.main), |e| e.child(div().pt(px(5.)).text_color(cx.theme().yellow).child(t("本机没有，会用回退字体")))),
            )
            .child(line().child(label(t("回退字体"))).child(h_flex().flex_1().min_w_0().flex_wrap().gap_2().children(chips).child(div().w(px(130.)).child(Input::new(&self.prefs.add[ix]).small().aria_label(t("添加字体名")))).child(menu("more-fonts", false, cx))))
            .child(
                line()
                    .items_center()
                    .child(label(t("字号")).pt_0())
                    .child(div().w(px(150.)).child(Slider::new(&self.prefs.size[ix]).accessibility_label(t("字号"))))
                    .child(format!("{} px", prefs.size))
                    .when(ix == 1, |e| {
                        e.child(div().ml_4().child(Checkbox::new("ligatures").label(t("启用连字")).checked(self.settings.ligatures).on_change(cx.listener(|this, on, _, cx| {
                            this.settings.ligatures = *on;
                            this.restyle(cx);
                        }))))
                    }),
            )
            .child(sample)
    }
}

fn section(title: SharedString, content: impl IntoElement, cx: &App) -> impl IntoElement {
    h_flex().items_start().py_5().gap_6().border_t_1().border_color(cx.theme().border).child(div().w(px(110.)).flex_shrink_0().pt(px(4.)).font_weight(FontWeight::SEMIBOLD).child(title)).child(div().flex_1().min_w_0().child(content))
}

