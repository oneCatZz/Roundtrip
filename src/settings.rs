//! 设置页：语言、明暗、配色、字体和集合文件夹。

use crate::{
    app::*,
    i18n::{self, t},
    response::json_colors,
    net::{self, Proxy},
    secrets::Secrets,
    shell::{page_head, picker, segments, toast},
    store::{FontPrefs, Lang, Mode, PROXY_KEY, ProxyMode, Settings},
    theme,
};
use gpui_kit::{
    component::{
        button::{Button, ButtonVariants as _},
        checkbox::Checkbox,
        color_picker::{ColorPicker, ColorPickerEvent, ColorPickerState},
        input::{Input, InputEvent, InputState},
        select::{SearchableVec, Select, SelectEvent, SelectState},
        slider::{Slider, SliderEvent, SliderState},
        *,
    },
    prelude::FluentBuilder as _,
    *,
};

/// 可以搜索的字体下拉。
type FontSelect = SelectState<SearchableVec<SharedString>>;

/// 设置页里有自己状态的控件。
pub struct Prefs {
    accent: Entity<ColorPickerState>,
    base: Entity<ColorPickerState>,
    strength: Entity<SliderState>,
    main: [Entity<FontSelect>; 2],
    add: [Entity<FontSelect>; 2],
    size: [Entity<SliderState>; 2],
    address: Entity<InputState>,
    user: Entity<InputState>,
    password: Entity<InputState>,
    skip: Entity<InputState>,
    timeout: Entity<InputState>,
    pub scroll: ScrollHandle,
    _events: Vec<Subscription>,
}

impl Prefs {
    pub fn new(settings: &Settings, fonts: &[String], window: &mut Window, cx: &mut Context<Roundtrip>) -> Self {
        let picker = |hex: &str, window: &mut Window, cx: &mut Context<Roundtrip>| {
            let color = theme::hex(hex);
            cx.new(|cx| ColorPickerState::new(window, cx).default_value(color))
        };
        let (accent, base) = (picker(&settings.custom.accent, window, cx), picker(&settings.custom.base, window, cx));
        let slider = |min: f32, max: f32, step: f32, value: f32, cx: &mut Context<Roundtrip>| cx.new(|_| SliderState::new().min(min).max(max).step(step).default_value(value));
        let strength = slider(0., 40., 1., settings.custom.strength, cx);
        let size = [slider(12., 16., 0.5, settings.ui.size, cx), slider(11., 18., 0.5, settings.code.size, cx)];
        // 以 . 和 @ 开头的是系统内部字体和竖排变体，不列出来
        let names: Vec<SharedString> = fonts.iter().filter(|f| !f.starts_with(['.', '@'])).map(|f| f.clone().into()).collect();
        let mut select = |chosen: &str| {
            let at = names.iter().position(|n| n.eq_ignore_ascii_case(chosen)).map(IndexPath::new);
            cx.new(|cx| SelectState::new(SearchableVec::<SharedString>::new(names.clone()), at, window, cx).searchable(true))
        };
        let main = [select(&settings.ui.main), select(&settings.code.main)];
        let add = [select(""), select("")];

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
            // 清空选择就是回到系统默认
            events.push(cx.subscribe(&main[ix], move |this, _, event: &SelectEvent<SearchableVec<SharedString>>, cx| {
                let SelectEvent::Confirm(name) = event;
                this.font_prefs(ix).main = name.as_ref().map(|n| n.to_string()).unwrap_or_default();
                this.restyle(cx);
            }));
            events.push(cx.subscribe_in(&add[ix], window, move |this, state, event: &SelectEvent<SearchableVec<SharedString>>, window, cx| {
                let SelectEvent::Confirm(Some(name)) = event else { return };
                this.add_fallback(ix, name.to_string(), cx);
                state.update(cx, |s, cx| s.set_selected_index(None, window, cx));
            }));
        }

        let net = &settings.network;
        let input = |value: String, hint: SharedString, window: &mut Window, cx: &mut Context<Roundtrip>| cx.new(|cx| InputState::new(window, cx).placeholder(hint).default_value(value));
        let address = input(net.address.clone(), "127.0.0.1:7890".into(), window, cx);
        let user = input(net.user.clone(), t("可以留空"), window, cx);
        let skip = input(net.skip.clone(), "localhost, 192.168.0.0/16, *.local".into(), window, cx);
        let password = if net.proxy == ProxyMode::Manual { Secrets::default().get(PROXY_KEY).unwrap_or_default() } else { String::new() };
        let password = cx.new(|cx| InputState::new(window, cx).placeholder(t("可以留空")).masked(true).default_value(password));
        let timeout = cx.new(|cx| InputState::new(window, cx).validate(|text, _| text.len() <= 6 && text.chars().all(|c| c.is_ascii_digit())).default_value(net.timeout.to_string()));
        for state in [&address, &user, &password, &skip, &timeout] {
            events.push(cx.subscribe(state, |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    this.read_network(cx);
                }
            }));
        }
        Self { accent, base, strength, main, add, size, address, user, password, skip, timeout, scroll: ScrollHandle::new(), _events: events }
    }

    pub fn proxy_password(&self, cx: &App) -> String {
        self.password.read(cx).value().to_string()
    }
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

    /// 把网络设置的几个输入框存下来。
    fn read_network(&mut self, cx: &mut Context<Self>) {
        let text = |state: &Entity<InputState>| state.read(cx).value().trim().to_string();
        let prefs = &self.prefs;
        let (address, user, skip, timeout) = (text(&prefs.address), text(&prefs.user), text(&prefs.skip), text(&prefs.timeout).parse());
        let net = &mut self.settings.network;
        (net.address, net.user, net.skip) = (address, user, skip);
        // 正在改、暂时是空的时候，先用原来的
        net.timeout = timeout.unwrap_or(net.timeout);
        self.touch(cx);
    }

    fn set_proxy(&mut self, mode: ProxyMode, window: &mut Window, cx: &mut Context<Self>) {
        if mode == ProxyMode::Manual && self.settings.network.proxy != mode {
            let saved = self.ws.secrets.get(PROXY_KEY).unwrap_or_default();
            self.prefs.password.update(cx, |s, cx| s.set_value(saved, window, cx));
        }
        self.settings.network.proxy = mode;
        self.touch(cx);
    }

    fn proxy_editor(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let (net, prefs, muted) = (&self.settings.network, &self.prefs, cx.theme().muted_foreground);
        let modes = segments("proxy", net.proxy as usize, [t("跟随系统"), t("手动填写"), t("不用代理")], cx).small().on_click(cx.listener(|this, ix: &usize, window, cx| this.set_proxy([ProxyMode::System, ProxyMode::Manual, ProxyMode::Off][*ix], window, cx)));
        let field = |name: SharedString, state: &Entity<InputState>| h_flex().gap_3().child(div().w(px(88.)).flex_shrink_0().text_color(muted).child(name.clone())).child(div().w(px(300.)).child(Input::new(state).small().aria_label(name)));
        let wrong = (net.proxy == ProxyMode::Manual && !net.address.is_empty()).then(|| Proxy::parse(&net.address).err()).flatten();
        v_flex().gap_3().child(h_flex().child(modes)).map(|e| match net.proxy {
            ProxyMode::System => e.child(div().text_color(muted).child(t("发送时读取系统的代理设置，本机地址直接连接。自动配置脚本（PAC）不支持。"))),
            ProxyMode::Off => e,
            ProxyMode::Manual => e
                .child(field(t("地址"), &prefs.address))
                .children(wrong.map(|why| div().text_color(cx.theme().yellow).child(i18n::tr(&why))))
                .child(field(t("用户名"), &prefs.user))
                .child(field(t("密码"), &prefs.password))
                .child(field(t("不走代理"), &prefs.skip))
                .child(div().text_color(muted).child(t("默认是 HTTP 代理，SOCKS5 代理前面加 socks5://。密码存进系统钥匙串。"))),
        })
    }

    fn certificate_editor(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let project = self.settings.project().cloned().unwrap_or_default();
        let muted = cx.theme().muted_foreground;
        v_flex()
            .gap_3()
            .child(div().text_color(muted).child(i18n::tf("只对当前项目“{}”生效。系统里已经信任的证书不用再选。", &[&project.name])))
            .when(!project.ca.is_empty(), |e| e.child(div().px_3().py_2().rounded(cx.theme().radius).bg(cx.theme().muted).font_family(cx.theme().mono_font_family.clone()).child(project.ca.clone())))
            .child(
                h_flex()
                    .gap_2()
                    .child(Button::new("choose-ca").outline().small().label(if project.ca.is_empty() { t("信任一个证书文件") } else { t("更换证书") }).disabled(project.insecure).on_click(cx.listener(|this, _, window, cx| this.choose_ca(window, cx))))
                    .when(!project.ca.is_empty(), |e| {
                        e.child(Button::new("drop-ca").outline().small().label(t("不再信任")).on_click(cx.listener(|this, _, _, cx| {
                            if let Some(project) = this.settings.project_mut() {
                                project.ca.clear();
                            }
                            this.touch(cx);
                        })))
                    }),
            )
            .child(h_flex().child(Checkbox::new("insecure").label(t("不检查证书")).checked(project.insecure).on_change(cx.listener(|this, on: &bool, _, cx| {
                if let Some(project) = this.settings.project_mut() {
                    project.insecure = *on;
                }
                this.touch(cx);
            }))))
            .when(project.insecure, |e| e.child(div().text_color(cx.theme().yellow).child(t("连接可能被中间人冒充，只在自己的测试环境里打开。"))))
    }

    /// 选一个 PEM 或 DER 证书文件。
    fn choose_ca(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let root = self.settings.workspace.clone();
        let paths = cx.prompt_for_paths(PathPromptOptions { files: true, directories: false, multiple: false, prompt: None });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = paths.await else { return };
            let Some(path) = paths.first().map(|p| p.display().to_string()) else { return };
            let checked = net::tls(false, &path);
            this.update_in(cx, |this, window, cx| {
                if let Err(why) = checked {
                    return window.push_notification(toast(notification::NotificationType::Warning, i18n::tr(&why)), cx);
                }
                // 选的时候换了项目就不算数
                if let Some(project) = this.settings.project_mut().filter(|p| p.path == root) {
                    project.ca = path;
                }
                this.touch(cx);
            })
            .ok();
        })
        .detach();
    }

    /// 重新套用配色和字体，系统明暗变化时也需要刷新。
    pub fn apply_appearance(&self, cx: &mut Context<Self>) {
        theme::apply(&self.settings, &self.fonts, cx);
        // 让已有的编辑器重新计算高亮，不重置文本、选区或滚动位置。
        for editor in [
            &self.response, &self.body, &self.variables, &self.note, &self.source,
            &self.before, &self.after, &self.group_form.before, &self.group_form.after,
        ] {
            editor.update(cx, |state, cx| state.refresh(cx));
        }
        for message in self.streams.values().flat_map(|stream| &stream.messages) {
            for view in message.big.iter().flatten() {
                if let crate::response::Big::Editor(editor) = view {
                    editor.update(cx, |state, cx| state.refresh(cx));
                }
            }
        }
    }

    fn restyle(&mut self, cx: &mut Context<Self>) {
        self.apply_appearance(cx);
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
        let hints = [(&self.filter, t("筛选")), (&self.url, t("输入地址，或粘贴 cURL")), (&self.find, t("搜索，或 $.路径"))];
        for (state, hint) in hints {
            state.update(cx, |s, cx| s.set_placeholder(hint, window, cx));
        }
        self.store(cx);
        self.load(window, cx);
        self.load_env_rows(window, cx);
        self.refresh_tree(cx);
        self.touch(cx);
    }

    fn reset_prefs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let fresh = Settings::default();
        let old = std::mem::take(&mut self.settings);
        self.settings = Settings { light: fresh.light, dark: fresh.dark, code_themes: fresh.code_themes, mode: fresh.mode, custom: fresh.custom, ui: fresh.ui, code: fresh.code, ligatures: fresh.ligatures, ..old };
        self.prefs = Prefs::new(&self.settings, &self.fonts, window, cx);
        self.restyle(cx);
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
        let langs = segments("lang", s.lang as usize, ["简体中文", "English"], cx).small().on_click(cx.listener(|this, ix: &usize, window, cx| this.set_lang([Lang::Zh, Lang::En][*ix], window, cx)));
        let modes = segments("mode", s.mode as usize, [t("跟随系统"), t("浅色"), t("深色")], cx).small().on_click(cx.listener(|this, ix: &usize, _, cx| {
            this.settings.mode = [Mode::System, Mode::Light, Mode::Dark][*ix];
            this.restyle(cx);
        }));
        let custom = s.light == theme::CUSTOM || s.dark == theme::CUSTOM;
        let (light, dark) = (self.swatches(false, cx).into_any_element(), self.swatches(true, cx).into_any_element());
        let (ui, code) = (self.font_editor(0, cx).into_any_element(), self.font_editor(1, cx).into_any_element());
        let code_themes = v_flex().gap_2()
            .child(self.code_theme_picker(false, cx))
            .child(self.code_theme_picker(true, cx));
        let (proxy, certificates) = (self.proxy_editor(cx).into_any_element(), self.certificate_editor(cx).into_any_element());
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
            .child(section(t("代码主题"), code_themes, cx))
            .child(section(t("代码字体"), code, cx))
            .child(section(t("代理"), proxy, cx))
            .child(section(
                t("超时时间"),
                v_flex()
                    .gap_2()
                    .child(h_flex().gap_2().child(div().w(px(90.)).child(Input::new(&self.prefs.timeout).small().aria_label(t("超时时间")))).child(t("秒")))
                    .child(div().text_color(muted).child(t("对方这么久没有任何回应就停止等待，0 表示一直等。单个请求可以在“选项”里另外设置。"))),
                cx,
            ))
            .child(section(t("证书"), certificates, cx))
            .child(section(
                t("集合文件夹"),
                v_flex()
                    .gap_3()
                    .child(div().text_color(muted).child(t("每个请求存成一个 TOML 文本文件，放进 Git 就能看差异、合并和回退。")))
                    .child(div().px_3().py_2().rounded(cx.theme().radius).bg(cx.theme().muted).font_family(cx.theme().mono_font_family.clone()).child(s.workspace.display().to_string()))
                    .child(
                        h_flex()
                            .gap_2()
                            .child(Button::new("choose-folder").outline().small().label(t("添加文件夹为项目")).on_click(cx.listener(|this, _, window, cx| this.add_folder(window, cx))))
                            .child(Button::new("reveal-folder").outline().small().label(t("打开文件夹")).on_click(cx.listener(|this, _, _, cx| cx.reveal_path(&this.ws.root.join("collections")))))
                            .child(Button::new("reload").outline().small().label(t("重新读取")).tooltip(t("在外面改过文件，比如 git pull 之后使用")).on_click(cx.listener(|this, _, window, cx| this.reopen(window, cx)))),
                    ),
                cx,
            ))
            .child(self.version_section(cx));
        v_flex()
            .size_full()
            .child(page_head(t("设置"), t("改动立即生效"), cx).max_w(px(900.)).child(Button::new("reset").outline().label(t("恢复默认外观")).on_click(cx.listener(|this, _, window, cx| this.reset_prefs(window, cx)))))
            .child(div().id("settings").flex_1().min_h_0().overflow_y_scroll().track_scroll(&self.prefs.scroll).child(sections))
    }

    fn code_theme_picker(&self, dark: bool, cx: &mut Context<Self>) -> Div {
        let ix = dark as usize;
        let names: Vec<_> = std::iter::once("").chain(theme::code_names(dark)).collect();
        let current = names.iter().position(|name| *name == self.settings.code_themes[ix]).unwrap_or(0);
        let labels = names.iter().map(|name| if name.is_empty() { t("跟随应用主题") } else { SharedString::from(*name) }).collect();
        let menu = picker(("code-theme", ix), None, None, labels, current, cx, move |this, at, _, cx| {
            this.settings.code_themes[ix] = names[at].into();
            this.restyle(cx);
        }).into_any_element();
        let theme = cx.theme();
        let config = if dark { &theme.dark_theme } else { &theme.light_theme };
        let mut preview = gpui_kit::component::theme::Theme::default();
        preview.apply_config(config);
        let text = r#"{ "id": 42, "name": "Roundtrip", "ok": true, "error": null }"#;
        h_flex().gap_2().flex_wrap()
            .child(div().text_color(theme.muted_foreground).child(if dark { t("深色") } else { t("浅色") }))
            .child(div().w(px(180.)).child(menu))
            .child(div().px_3().py_2().rounded(theme.radius).border_1().border_color(theme.border)
                .bg(preview.background).text_color(preview.foreground).font(self.code_font(cx)).text_size(px(self.settings.code.size))
                .child(StyledText::new(text).with_highlights(json_colors(text, &preview))))
    }

    fn swatches(&self, dark: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let current = if dark { &self.settings.dark } else { &self.settings.light };
        h_flex().flex_wrap().items_start().gap_3().children(theme::names(dark).map(|name| {
            let [shell, window, button, accent] = theme::swatch(&self.settings, name, dark);
            let chosen = current == name;
            let line = cx.theme().border;
            let bar = |w: f32, h: f32, color: Hsla| div().w(px(w)).h(px(h)).rounded(px(2.)).bg(color);
            v_flex()
                .id(SharedString::from(format!("{name}-{dark}")))
                .role(Role::Button)
                .aria_label(format!("{} {}", if dark { t("深色配色") } else { t("浅色配色") }, t(name)))
                .gap_1()
                .w(px(132.))
                .cursor_pointer()
                .child(
                    div().p(px(2.)).rounded(px(11.)).border_2().border_color(if chosen { cx.theme().link } else { gpui_kit::transparent_black() }).child(
                        h_flex().h(px(62.)).items_stretch().rounded(px(7.)).overflow_hidden().border_1().border_color(line).bg(shell).child(v_flex().w(px(24.)).p(px(6.)).gap(px(4.)).children([0.35, 0.2, 0.2].map(|a| bar(12., 3., button.opacity(a))))).child(
                            v_flex().flex_1().mt(px(7.)).rounded_tl(px(5.)).bg(window).p(px(7.)).gap(px(5.)).child(bar(26., 10., button)).child(bar(42., 3., accent)).child(bar(30., 3., button.opacity(0.25))),
                        ),
                    ),
                )
                .child(div().px(px(2.)).truncate().text_size(px(self.settings.ui.size - 1.)).child(t(name)))
                .on_click(cx.listener(move |this, _, _, cx| this.set_scheme(name, dark, cx)))
        }))
    }

    fn font_editor(&self, ix: usize, cx: &mut Context<Self>) -> impl IntoElement {
        let prefs = if ix == 0 { &self.settings.ui } else { &self.settings.code };
        let muted = cx.theme().muted_foreground;
        let has = |name: &str| self.fonts.iter().any(|f| f.eq_ignore_ascii_case(name));
        let label = |text: SharedString| h_flex().w(px(72.)).flex_shrink_0().text_color(muted).child(text);
        let select = |state: &Entity<FontSelect>, name: SharedString, hint: SharedString| Select::new(state).small().placeholder(hint).search_placeholder(t("搜索字体")).accessibility_label(name);
        let main = if prefs.main.is_empty() { t("系统默认") } else { prefs.main.clone().into() };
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
            sample.font(self.code_font(cx)).text_size(px(prefs.size)).child(StyledText::new(text).with_highlights(json_colors(text, cx.theme()))).child("0O 1lI  =>  !=  >=  ->")
        };
        v_flex()
            .gap_3()
            .child(
                line()
                    .child(label(t("主字体")).h(CONTROL))
                    .child(div().w(px(230.)).child(select(&self.prefs.main[ix], t("主字体"), main).cleanable(true)))
                    .when(!prefs.main.is_empty() && !has(&prefs.main), |e| e.child(h_flex().h(CONTROL).text_color(cx.theme().yellow).child(t("本机没有，会用回退字体")))),
            )
            .child(line().child(label(t("回退字体")).h(px(28.))).child(h_flex().flex_1().min_w_0().flex_wrap().gap_2().children(chips).child(div().w(px(180.)).child(select(&self.prefs.add[ix], t("添加字体"), t("添加字体"))))))
            .child(
                line()
                    .items_center()
                    .child(label(t("字号")))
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

/// 小号控件的高度；左边的标题用同样的高度，才能和控件对齐。
const CONTROL: Rems = Rems(1.5);

pub fn section(title: SharedString, content: impl IntoElement, cx: &App) -> impl IntoElement {
    h_flex().items_start().py_5().gap_6().border_t_1().border_color(cx.theme().border).child(h_flex().w(px(110.)).min_h(CONTROL).flex_shrink_0().font_weight(FontWeight::SEMIBOLD).child(title)).child(div().flex_1().min_w_0().child(content))
}

