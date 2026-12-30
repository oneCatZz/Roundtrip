//! 请求页：地址栏和左侧的请求面板。

use crate::{
    app::*,
    codegen,
    hints,
    http::Phase,
    i18n::{t, tf},
    import,
    model::{Assert, AuthKind, BodyKind, Endpoint, Extract, Field, Grant, Op, Pair, Protocol, bodyless, essence, is_json, is_type, json_fault, mime_of},
    oauth,
    shell::{badge, badge_color, badge_text, empty, panel, picker, segments, send_keys, status_color, toast},
    theme,
};
use gpui_kit::{
    assets::IconName as Glyph,
    base::{ResizeHandleRenderer, h_resizable},
    component::{
        button::{Button, ButtonVariants as _},
        checkbox::Checkbox,
        highlighter::{Diagnostic, DiagnosticSeverity},
        input::{Editor, EditorState, Input, RopeExt as _},
        menu::{DropdownMenu as _, PopupMenu, PopupMenuItem},
        resizable::resizable_panel,
        spinner::Spinner,
        tab::TabBar,
        tooltip::Tooltip,
        *,
    },
    prelude::FluentBuilder as _,
    *,
};
use std::{cell::Cell, rc::Rc};

/// 每种协议用得到的标签。
pub fn tabs(protocol: Protocol) -> &'static [ReqTab] {
    use ReqTab::*;
    match protocol {
        Protocol::Http => &[Params, Body, Headers, Auth, Asserts, Extracts, Scripts, Options, Note, Source],
        Protocol::Graphql => &[Body, Variables, Headers, Auth, Asserts, Extracts, Scripts, Options, Note, Source],
        Protocol::Ws => &[Body, Params, Headers, Auth, Note, Source],
    }
}

impl Roundtrip {
    pub fn request_page(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let split = |e: Div| e.size_full();
        v_flex()
            .flex_1()
            .min_w_0()
            .p_2()
            .pt(px(1.))
            .when(self.settings.sidebar, |e| e.pl_0())
            .child(self.address(window, cx))
            .child(self.preview(cx).unwrap_or_else(|| div().h_2().flex_shrink_0()))
            .child(
                div().flex_1().min_h_0().child(
                    h_resizable("exchange")
                        .with_handle_appearance(grip())
                        .child(resizable_panel().size_range(px(280.)..px(4000.)).child(split(div()).pr_1().child(self.request_panel(cx))))
                        .child(resizable_panel().size_range(px(280.)..px(4000.)).child(split(div()).pl_1().child(self.response_panel(window, cx)))),
                ),
            )
    }

    fn address(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let id = self.current.unwrap_or_default();
        let protocol = self.endpoint().map(|e| e.protocol).unwrap_or_default();
        let mono = cx.theme().mono_font_family.clone();
        let (sending, live) = self.busy(id);
        let label = self.send_label(id);
        let method = if protocol == Protocol::Http {
            let at = METHODS.iter().position(|m| *m == self.method).unwrap_or(0);
            let tone = badge_color(&self.method, cx);
            let button = picker("method", None, Some(badge_text(&self.method, cx)), METHODS.map(SharedString::from).to_vec(), at, cx, |this, ix, _, cx| {
                this.method = METHODS[ix].into();
                this.leave_body(cx);
                // 标签和左侧列表显示的是接口里的方法，不等自动保存，马上更新
                this.store(cx);
                this.touch(cx);
            });
            let button = button.into_any_element();
            div().rounded(cx.theme().radius).bg(tone.opacity(0.12)).font_family(mono.clone()).font_weight(FontWeight::SEMIBOLD).child(button)
        } else {
            div().px_3().child(badge(self.endpoint().map_or("", |e| e.badge()), cx))
        };
        let view = cx.entity();
        let importer = view.clone();
        let more = Button::new("more").ghost().small().icon(IconName::Ellipsis).tooltip(t("更多操作")).dropdown_menu(move |menu, _, _| Self::endpoint_menu(&view, id, menu));
        let (accent, primary) = (theme::accent(cx.theme()), cx.theme().primary);
        let editing = self.url.focus_handle(cx).is_focused(window);
        let send = Button::new("send").h(px(28.)).min_w(px(80.)).label(label.clone()).tooltip(format!("{label}  {}", send_keys()));
        let send = if sending {
            send.outline().icon(Spinner::new())
        } else if live {
            send.outline().icon(Glyph::Unplug)
        } else {
            let icon = if protocol.is_live() { Glyph::Plug } else { Glyph::Send };
            // 投影用按钮自己的颜色，看起来是浮起来的
            send.primary().icon(icon).shadow(vec![BoxShadow::new(px(0.), px(2.), primary.opacity(0.35)).blur_radius(px(8.))])
        };
        panel(cx)
            .when(editing, |e| e.border_color(accent))
            .flex()
            .items_center()
            .h(px(40.))
            .flex_shrink_0()
            .px(px(5.))
            .gap_1()
            .child(method)
            .child(div().flex_1().min_w_0().font_family(mono).child(hints::marked(Input::new(&self.url), &Rc::new(self.vars())).appearance(false).list(&self.url_picks).aria_label(t("请求地址")).on_paste(move |item, window, cx| item.text().is_some_and(|text| importer.update(cx, |this, cx| this.import_curl(&text, window, cx))))))
            .child(Button::new("copy-url").ghost().small()
                .icon(if self.did_copy("url", 0) { IconName::CircleCheck } else { IconName::Copy })
                .disabled(self.url.read(cx).value().is_empty())
                .tooltip(t("复制地址栏内容"))
                .on_click(cx.listener(|this, _, _, cx| {
                    let text = this.url.read(cx).value().to_string();
                    this.copy_inline("url", 0, text, cx);
                })))
            .child(more)
            .when_some(crate::shell::env_color(self.safety().color, cx), |e, color| {
                let name = self.env_name();
                e.child(div().id("send-env").w(px(3.)).h(px(20.)).rounded_full().bg(color)
                    .tooltip(move |window, cx| Tooltip::new(name.clone()).build(window, cx)))
            })
            .child(send.on_click(cx.listener(|this, _, window, cx| this.send(window, cx))))
    }

    /// 是否正在等响应、是否连着长连接。
    fn busy(&self, id: usize) -> (bool, bool) {
        (self.waiting(id), self.streams.get(&id).is_some_and(|s| s.live.is_some()))
    }

    /// 再点一次发送会做什么。
    fn send_label(&self, id: usize) -> SharedString {
        let (sending, live) = self.busy(id);
        match (self.ws.get(id).is_some_and(|e| e.protocol.is_live()), live, sending) {
            (_, true, _) => t("断开"),
            (true, false, _) => t("连接"),
            (_, _, true) => t("取消"),
            _ => t("发送"),
        }
    }

    /// 对一个接口能做的操作，不要求它是当前打开的那个。
    fn endpoint_menu(view: &Entity<Self>, id: usize, menu: PopupMenu) -> PopupMenu {
        type Act = fn(&mut Roundtrip, usize, &mut Window, &mut Context<Roundtrip>);
        let item = |label: &'static str, act: Act| {
            let view = view.clone();
            PopupMenuItem::new(t(label)).on_click(move |_, window, cx| view.update(cx, |this, cx| act(this, id, window, cx)))
        };
        menu.item(item("重命名或移动", |this, id, window, cx| this.edit_dialog(Some(id), window, cx)))
            .item(item("复制一份", |this, id, window, cx| this.duplicate(id, window, cx)))
            .item(item("复制 cURL", |this, id, window, cx| this.copy_curl(id, false, window, cx)))
            .item(item("复制脱敏 cURL", |this, id, window, cx| this.copy_curl(id, true, window, cx)))
            .item(item("生成代码", |this, id, window, cx| this.code_dialog(id, window, cx)))
            .item(item("在文件夹中显示", |this, id, _, cx| {
                this.flush(cx);
                let path = this.ws.path_of(id).split('/').fold(this.ws.root.join("collections"), |p, part| p.join(part));
                cx.reveal_path(&path);
            }))
            .separator()
            .item(item("删除", |this, id, window, cx| this.delete_dialog(id, window, cx)).danger())
    }

    /// 侧边栏里右键一个接口的菜单：比“更多操作”多一项发送。
    pub fn side_menu(view: &Entity<Self>, id: usize, menu: PopupMenu, cx: &App) -> PopupMenu {
        let this = view.read(cx);
        // 历史记录里的接口可能已经删了
        if this.ws.get(id).is_none() {
            return menu;
        }
        let send = PopupMenuItem::new(this.send_label(id)).on_click({
            let view = view.clone();
            move |_, window, cx| {
                view.update(cx, |this, cx| {
                    this.select(id, window, cx);
                    this.send(window, cx);
                })
            }
        });
        Self::endpoint_menu(view, id, menu.item(send).separator())
    }

    /// 替换变量后的真实地址，没有值的变量标红；和地址栏里写的一样就不显示。
    fn preview(&self, cx: &App) -> Option<Div> {
        let text = |s: &Entity<input::InputState>| s.read(cx).value().to_string();
        let written = text(&self.url);
        let draft = Endpoint {
            folder: self.endpoint().map(|e| e.folder.clone()).unwrap_or_default(),
            url: written.clone(),
            params: self.params.iter().map(|r| Pair { on: r.on, name: text(&r.name), value: text(&r.value) }).collect(),
            ..Default::default()
        };
        let vars = self.vars();
        let url = Self::resolved_url(&self.ws.resolve(&draft), &vars);
        if url == written {
            return None;
        }
        let undefined = HighlightStyle { color: Some(cx.theme().red), ..Default::default() };
        let mut marks = vec![];
        let mut from = 0;
        while let Some(start) = url[from..].find("{{").map(|i| i + from) {
            let Some(end) = url[start..].find("}}").map(|i| i + start + 2) else { break };
            // 内置函数发送时才算，这里显示名字，不算没有值；参数里的空格已经转义过
            let inner = url[start..end].replace("%20", " ");
            if !crate::model::is_ref(inner[2..inner.len() - 2].trim()) || crate::model::problem(&inner, &vars).is_some() {
                marks.push((start..end, undefined));
            }
            from = end;
        }
        let line = div()
            .px_3()
            .py_2()
            .text_size(px(self.settings.ui.size - 1.))
            .font_family(cx.theme().mono_font_family.clone())
            .text_color(cx.theme().muted_foreground)
            .child(div().id("resolved-url").truncate().child(StyledText::new(url.clone()).with_highlights(marks))
                .tooltip(move |window, cx| Tooltip::new(url.clone()).max_w(px(600.)).build(window, cx)));
        Some(line)
    }

    fn copy_curl(&mut self, id: usize, masked: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.store(cx);
        let Some(endpoint) = self.ws.get(id) else { return };
        match self.prepared(endpoint) {
            Ok(request) if masked => self.copy(import::masked_curl(request), "已隐藏路径和请求值，仍包含主机名和字段名", window, cx),
            Ok(request) => self.copy(import::to_curl(&request), "已复制，变量已替换成当前环境的值", window, cx),
            Err(message) => window.push_notification(toast(notification::NotificationType::Warning, crate::i18n::tr(&message)), cx),
        }
    }

    fn code_dialog(&mut self, id: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.store(cx);
        let Some(endpoint) = self.ws.get(id) else { return };
        let request = match self.prepared(endpoint) {
            _ if endpoint.protocol.is_live() => Err("WebSocket 请求不能生成代码".to_string()),
            request => request,
        };
        let request = match request {
            Ok(request) => request,
            Err(message) => return window.push_notification(toast(notification::NotificationType::Warning, crate::i18n::tr(&message)), cx),
        };
        let editors = codegen::TARGETS.map(|(_, language, make)| cx.new(|cx| EditorState::new(window, cx).language(language).line_number(false).soft_wrap(true).default_value(make(&request))));
        let (chosen, view) = (Rc::new(Cell::new(1)), cx.entity());
        window.open_dialog(cx, move |dialog, _, cx| {
            let tabs = segments("code-language", chosen.get(), codegen::TARGETS.map(|(name, ..)| name), cx).small().on_click({
                let chosen = chosen.clone();
                move |ix: &usize, window, _| {
                    chosen.set(*ix);
                    window.refresh();
                }
            });
            let editor = editors[chosen.get()].clone();
            let font = view.read(cx).code_font(cx);
            let (text, copier) = (editor.clone(), view.clone());
            dialog
                .title(t("生成代码"))
                .w(px(680.))
                .on_ok(|_, _, _| false)
                .child(
                    v_flex()
                        .gap_3()
                        .child(h_flex().child(tabs))
                        .child(div().h(px(340.)).border_1().border_color(cx.theme().border).rounded(cx.theme().radius).overflow_hidden().child(Editor::new(&editor).font(font).appearance(false).readonly(true).h_full().aria_label(t("生成的代码"))))
                        .child(div().text_color(cx.theme().muted_foreground).child(t("变量已替换成当前环境的值，密钥也在里面，发给别人前先检查。"))),
                )
                .footer(h_flex().justify_end().child(Button::new("copy-code").primary().icon(if view.read(cx).did_copy("code", chosen.get()) { IconName::CircleCheck } else { IconName::Copy }).label(t("复制")).on_click({
                    let index = chosen.get();
                    move |_, _, cx| {
                        let text = text.read(cx).value().to_string();
                        copier.update(cx, |this, cx| this.copy_inline("code", index, text, cx));
                    }
                })))
        });
    }

    fn request_panel(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let protocol = self.endpoint().map(|e| e.protocol).unwrap_or_default();
        // 正停在请求体上时先不收起，免得清空内容时标签突然消失
        let body = protocol != Protocol::Http || self.req_tab == ReqTab::Body || self.takes_body(cx);
        let list: Vec<ReqTab> = tabs(protocol).iter().copied().filter(|tab| body || *tab != ReqTab::Body).collect();
        let count = |rows: &[Row]| rows.iter().filter(|r| r.on && !r.name.read(cx).value().is_empty()).count();
        let labels = list.iter().map(|tab| {
            let (name, n) = match tab {
                ReqTab::Params => (t("参数"), count(&self.params)),
                ReqTab::Body => (
                    match protocol {
                        Protocol::Graphql => t("查询"),
                        Protocol::Ws => t("消息"),
                        _ => t("请求体"),
                    },
                    if protocol == Protocol::Http && self.kind.is_form() { count(&self.form) } else { 0 },
                ),
                ReqTab::Variables => (t("变量"), 0),
                ReqTab::Headers => (t("请求头"), count(&self.headers)),
                ReqTab::Auth => (t("鉴权"), 0),
                ReqTab::Asserts => (t("断言"), self.asserts.len()),
                ReqTab::Extracts => (t("提取"), self.extracts.len()),
                ReqTab::Options => (t("选项"), self.stay as usize + !self.timeout.read(cx).value().is_empty() as usize),
                ReqTab::Scripts => (t("脚本"), [&self.before, &self.after].iter().filter(|s| !s.read(cx).value().trim().is_empty()).count()),
                ReqTab::Note => (t("备注"), 0),
                ReqTab::Source => (t("源文件"), 0),
            };
            if n > 0 { format!("{name} {n}").into() } else { name }
        });
        let bar = TabBar::new("request-tabs").underline().w_full().flex_shrink_0().px_3().selected_index(list.iter().position(|t| *t == self.req_tab).unwrap_or(0)).children(labels.collect::<Vec<SharedString>>()).on_click(cx.listener(
            move |this, ix: &usize, window, cx| {
                this.req_tab = list[*ix];
                if this.req_tab == ReqTab::Source {
                    this.show_source(window, cx);
                }
                cx.notify();
            },
        ))
        .when(self.req_tab == ReqTab::Body && protocol == Protocol::Http, |bar| {
            bar.suffix(self.kind_picker(cx))
        });
        let editor = |state, label: SharedString| Editor::new(state).font(self.code_font(cx)).appearance(false).h_full().aria_label(label);
        let content = match self.req_tab {
            ReqTab::Params => self.table(Rows::Params, cx).into_any_element(),
            ReqTab::Headers => self.table(Rows::Headers, cx).into_any_element(),
            ReqTab::Asserts => self.assert_table(cx).into_any_element(),
            ReqTab::Extracts => self.extract_table(cx).into_any_element(),
            ReqTab::Options => self.options_form(cx).into_any_element(),
            ReqTab::Auth => div().id("auth").size_full().overflow_y_scroll().child(self.auth_form(Whose::Request, cx).p_4()).into_any_element(),
            ReqTab::Scripts => div().id("hooks").size_full().overflow_y_scroll().child(self.script_editors(false, cx).p_4()).into_any_element(),
            ReqTab::Note => editor(&self.note, t("备注")).into_any_element(),
            ReqTab::Variables => editor(&self.variables, t("变量")).into_any_element(),
            ReqTab::Body if protocol == Protocol::Ws => {
                let connected = self.current.and_then(|id| self.streams.get(&id)).is_some_and(|s| s.connected);
                v_flex()
                    .size_full()
                    .child(div().flex_1().min_h_0().child(editor(&self.body, t("消息"))))
                    .child(h_flex().p_2().border_t_1().border_color(cx.theme().border).child(Button::new("send-message").outline().small().label(t("发送消息")).disabled(!connected).on_click(cx.listener(|this, _, window, cx| this.send_message(window, cx)))))
                    .into_any_element()
            }
            ReqTab::Body if protocol == Protocol::Http && self.kind.is_form() => self.table(Rows::Form, cx).into_any_element(),
            ReqTab::Body if protocol == Protocol::Http && self.kind == BodyKind::File => self.file_body(cx).into_any_element(),
            ReqTab::Body if protocol == Protocol::Http && self.kind == BodyKind::None => self.no_body(cx).into_any_element(),
            ReqTab::Body => {
                // 鼠标移到请求体上才显示
                let format = self.json_body(cx).then(|| {
                    div()
                        .absolute()
                        .top_2()
                        .right_4()
                        .rounded(cx.theme().radius)
                        .bg(cx.theme().background)
                        .invisible()
                        .group_hover("body", |e| e.visible())
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(Button::new("format-body").outline().small().icon(Glyph::WandSparkles).tooltip(t("格式化 JSON，写的注释会保留，发送时去掉")).on_click(cx.listener(|this, _, window, cx| this.format_body(window, cx))))
                });
                let fault = self.fault.as_ref().map(|fault| {
                    let tone = cx.theme().red;
                    h_flex()
                        .id("body-fault")
                        .px_3()
                        .py(px(6.))
                        .gap_2()
                        .flex_shrink_0()
                        .cursor_pointer()
                        .bg(tone.opacity(0.08))
                        .hover(|e| e.bg(tone.opacity(0.14)))
                        .child(Icon::new(IconName::CircleX).size_4().text_color(tone))
                        .child(div().flex_1().min_w_0().truncate().child(tf("第 {} 行：{}", &[&fault.line.to_string(), &t(fault.reason)])))
                        .on_click(cx.listener(|this, _, window, cx| this.show_fault(window, cx)))
                });
                v_flex()
                    .size_full()
                    .child(div().group("body").relative().flex_1().min_h_0().child(editor(&self.body, t("请求体"))).children(format))
                    .children(fault)
                    .into_any_element()
            }
            ReqTab::Source => v_flex()
                .size_full()
                .child(
                    h_flex()
                        .pl_3()
                        .pr_2()
                        .pt_2()
                        .gap_2()
                        .child(crate::shell::full_label("source-path", self.current.map(|id| format!("collections/{}", self.ws.path_of(id))).unwrap_or_default()).flex_1().text_color(cx.theme().muted_foreground))
                        .child(Button::new("copy-source").ghost().small().label(if self.did_copy("source", 0) { t("已复制") } else { t("复制") }).on_click(cx.listener(|this, _, _, cx| {
                            let text = this.source.read(cx).value().to_string();
                            this.copy_inline("source", 0, text, cx);
                        }))),
                )
                .child(div().flex_1().min_h_0().child(editor(&self.source, t("源文件")).readonly(true)))
                .into_any_element(),
        };
        panel(cx).size_full().flex().flex_col().child(bar).child(div().flex_1().min_h_0().child(content))
    }

    pub fn code_font(&self, cx: &App) -> Font {
        Font { family: cx.theme().mono_font_family.clone(), ..crate::theme::font(&self.settings.code, true, self.settings.ligatures, &self.fonts) }
    }

    /// 界面上的内容要不要带请求体，规则和 `Endpoint::takes_body` 一样。
    fn takes_body(&self, cx: &App) -> bool {
        let filled = |state: &Entity<input::InputState>| !state.read(cx).value().is_empty();
        !bodyless(&self.method)
            || match self.kind {
                BodyKind::None => false,
                BodyKind::File => !self.file.is_empty(),
                BodyKind::Multipart | BodyKind::Form => self.form.iter().any(|r| filled(&r.name) || filled(&r.value)),
                BodyKind::Json | BodyKind::Xml | BodyKind::Text => !self.body.read(cx).value().is_empty(),
            }
    }

    /// 换方法或换接口后用不到请求体，就从请求体标签回到参数。
    pub fn leave_body(&mut self, cx: &App) {
        let http = self.endpoint().is_some_and(|e| e.protocol == Protocol::Http);
        if http && self.req_tab == ReqTab::Body && !self.takes_body(cx) {
            self.req_tab = ReqTab::Params;
        }
    }

    /// 自己写的 Content-Type，不含参数。
    fn content_type(&self, cx: &App) -> Option<String> {
        let row = self.headers.iter().find(|r| r.on && is_type(&r.name.read(cx).value()))?;
        Some(essence(&row.value.read(cx).value()))
    }

    /// 发送时会自动带上的 Content-Type；自己写了就没有。
    fn auto_type(&self, cx: &App) -> Option<&'static str> {
        if self.endpoint().is_none_or(|e| e.protocol != Protocol::Http) || self.content_type(cx).is_some() || !self.takes_body(cx) {
            return None;
        }
        if self.kind == BodyKind::File && !self.file.is_empty() { Some(mime_of(&self.file)) } else { self.kind.mime() }
    }

    fn kind_picker(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let (view, current) = (cx.entity(), self.kind);
        Button::new("body-kind").ghost().small().icon(Glyph::FileText).label(t(current.label())).dropdown_caret(true).tooltip(t("请求体类型")).dropdown_menu(move |menu, _, _| {
            let item = |kind: BodyKind| {
                let view = view.clone();
                PopupMenuItem::new(t(kind.label())).checked(kind == current).on_click(move |_, window, cx| view.update(cx, |this, cx| this.set_kind(kind, window, cx)))
            };
            menu.label(t("表单"))
                .item(item(BodyKind::Multipart))
                .item(item(BodyKind::Form))
                .label(t("文本"))
                .item(item(BodyKind::Json))
                .item(item(BodyKind::Xml))
                .item(item(BodyKind::Text))
                .label(t("其他"))
                .item(item(BodyKind::File))
                .item(item(BodyKind::None))
        })
    }

    /// 换请求体类型。文本、表单和文件各存各的，换回来还在。
    fn set_kind(&mut self, kind: BodyKind, window: &mut Window, cx: &mut Context<Self>) {
        if kind == self.kind {
            return;
        }
        self.kind = kind;
        // Content-Type 跟着类型走：请求头里和默认值一样的去掉，自己改过的只停用
        let known = |mime: &str| mime == "text/plain" || [BodyKind::Multipart, BodyKind::Form, BodyKind::Json, BodyKind::Xml].iter().any(|k| k.mime() == Some(mime));
        self.headers.retain_mut(|r| {
            if !is_type(&r.name.read(cx).value()) {
                return true;
            }
            r.on = false;
            !known(r.value.read(cx).value().trim())
        });
        if kind.is_form() && self.form.is_empty() {
            let row = self.row(&Pair::new("", ""), window, cx);
            self.form.push(row);
        }
        self.touch(cx);
        self.check_body(cx);
    }

    fn no_body(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let kinds = [BodyKind::Json, BodyKind::Multipart, BodyKind::Form, BodyKind::File];
        empty(t("没有请求体"), t("选一种类型开始填写。上传文件用 multipart 表单。"), cx).child(
            h_flex().mt_3().gap_2().flex_wrap().justify_center().children(kinds.map(|kind| Button::new(kind.label()).outline().small().label(t(kind.label())).on_click(cx.listener(move |this, _, window, cx| this.set_kind(kind, window, cx))))),
        )
    }

    /// 整个请求体就是一个文件。
    fn file_body(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let (title, hint, label) = if self.file.is_empty() { (t("还没有选择文件"), t("文件内容会原样作为请求体发送。"), t("选择文件")) } else { (short(&self.file), self.file.clone().into(), t("更换文件")) };
        empty(title, hint, cx).child(Button::new("body-file").outline().small().mt_3().icon(Glyph::File).label(label).on_click(cx.listener(|this, _, window, cx| {
            this.ask_files(false, window, cx, |this, paths, _, _| this.file = paths.into_iter().next().unwrap_or_default());
        })))
    }

    /// 打开系统的选文件窗口；选的时候换了接口就不算数。
    fn ask_files(&mut self, multiple: bool, window: &mut Window, cx: &mut Context<Self>, done: impl FnOnce(&mut Self, Vec<String>, &mut Window, &mut Context<Self>) + 'static) {
        let id = self.current;
        let paths = cx.prompt_for_paths(PathPromptOptions { files: true, directories: false, multiple, prompt: None });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = paths.await else { return };
            this.update_in(cx, |this, window, cx| {
                if this.current == id {
                    done(this, paths.into_iter().map(|p| p.display().to_string()).collect(), window, cx);
                    this.touch(cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// 给表单选文件：`key` 是要放文件的那一行，没有就新加。一次选了多个，其余的用同样的名称各加一行。
    fn pick_files(&mut self, key: Option<usize>, window: &mut Window, cx: &mut Context<Self>) {
        self.ask_files(true, window, cx, move |this, paths, window, cx| {
            let mut paths = paths.into_iter();
            let mut name = String::from("file");
            if let Some(row) = key.and_then(|key| this.form.iter_mut().find(|r| r.id == key)) {
                let written = row.name.read(cx).value().to_string();
                if written.is_empty() {
                    row.name.update(cx, |s, cx| s.set_value(name.clone(), window, cx));
                } else {
                    name = written;
                }
                if let Some(path) = paths.next() {
                    row.file = true;
                    row.value.update(cx, |s, cx| s.set_value(path, window, cx));
                }
            } else {
                // 还空着的行不用留
                this.form.retain(|r| r.file || !r.name.read(cx).value().is_empty() || !r.value.read(cx).value().is_empty());
            }
            for value in paths {
                let row = this.form_row(&Field { on: true, name: name.clone(), value, file: true, mime: String::new() }, window, cx);
                this.form.push(row);
            }
        });
    }

    /// multipart 里一项的菜单：文本还是文件，以及它自己的 Content-Type。
    fn field_menu(view: Entity<Self>, row: &Row) -> impl IntoElement {
        fn item(view: &Entity<Roundtrip>, label: SharedString, on: bool, act: impl Fn(&mut Roundtrip, &mut Window, &mut Context<Roundtrip>) + 'static) -> PopupMenuItem {
            let view = view.clone();
            PopupMenuItem::new(label).checked(on).on_click(move |_, window, cx| view.update(cx, |this, cx| act(this, window, cx)))
        }
        let (key, file, current) = (row.id, row.file, row.mime.clone());
        Button::new(("field", key)).ghost().xsmall().icon(IconName::Ellipsis).tooltip(t("文本或文件")).dropdown_menu(move |menu, _, _| {
            let text = item(&view, t("文本"), !file, move |this, window, cx| {
                if let Some(row) = this.form.iter_mut().find(|r| r.id == key && r.file) {
                    row.file = false;
                    row.value.update(cx, |s, cx| s.set_value("", window, cx));
                }
                this.touch(cx);
            });
            let choose = item(&view, t("文件"), file, move |this, window, cx| this.pick_files(Some(key), window, cx));
            let mut mimes = vec!["", "application/json", "text/plain", "application/octet-stream"];
            if !mimes.contains(&current.as_str()) {
                mimes.push(&current);
            }
            mimes.iter().fold(menu.item(text).item(choose).separator().label("Content-Type"), |menu, mime| {
                let (label, mime) = (if mime.is_empty() { t("自动") } else { mime.to_string().into() }, mime.to_string());
                menu.item(item(&view, label, mime == current, move |this, _, cx| {
                    if let Some(row) = this.form.iter_mut().find(|r| r.id == key) {
                        row.mime = mime.clone();
                    }
                    this.touch(cx);
                }))
            })
        })
    }

    /// 请求体是不是 JSON。选了“其他文本”时先看 Content-Type，没有设置就看开头。
    fn json_body(&self, cx: &App) -> bool {
        if self.endpoint().is_none_or(|e| e.protocol != Protocol::Http) {
            return false;
        }
        if self.kind != BodyKind::Text {
            return self.kind == BodyKind::Json;
        }
        match self.content_type(cx) {
            Some(mime) if !mime.is_empty() => is_json(&mime),
            _ => {
                let mut head = self.body.read(cx).text().chars().skip_while(|c| c.is_whitespace());
                match (head.next(), head.next()) {
                    (Some('{'), next) => next != Some('{'),
                    (Some('['), _) | (Some('/'), Some('/' | '*')) => true,
                    _ => false,
                }
            }
        }
    }

    /// 检查请求体的 JSON，在编辑器里标出写错的地方。
    pub fn check_body(&mut self, cx: &mut Context<Self>) {
        self.fault = if self.json_body(cx) { json_fault(&self.body.read(cx).value()) } else { None };
        let found = self.fault.as_ref().map(|f| (f.range.clone(), t(f.reason)));
        self.body.update(cx, |s, cx| {
            let text = s.text().clone();
            let mark = found.map(|(range, reason)| Diagnostic::new(text.offset_to_position(range.start)..text.offset_to_position(range.end), reason).with_severity(DiagnosticSeverity::Error));
            if let Some(marks) = s.diagnostics_mut() {
                marks.reset(&text);
                marks.extend(mark);
            }
            cx.notify();
        });
        cx.notify();
    }

    /// 把光标移到写错的地方。
    fn show_fault(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // 可能刚改过，位置要重新算
        self.check_body(cx);
        let Some(start) = self.fault.as_ref().map(|f| f.range.start) else { return };
        self.body.update(cx, |s, cx| {
            let at = s.text().offset_to_position(start);
            s.set_cursor_position(at, window, cx);
        });
    }

    fn format_body(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.body.read(cx).value().to_string();
        if text.trim().is_empty() {
            return;
        }
        match crate::model::pretty_json(&text) {
            Ok(pretty) if pretty == text => {}
            Ok(pretty) => {
                self.body.update(cx, |s, cx| s.replace_all(pretty, window, cx));
                self.touch(cx);
            }
            Err(line) => window.push_notification(toast(notification::NotificationType::Warning, tf("第 {} 行附近不是有效的 JSON", &[&line.to_string()])), cx),
        }
    }

    fn send_message(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let vars = self.vars();
        let text = self.body.read(cx).value().to_string();
        if let Some(problem) = crate::model::problem(&text, &vars) {
            return window.push_notification(toast(notification::NotificationType::Warning, crate::i18n::tr(&problem)), cx);
        }
        let id = self.current;
        self.guard_send(true, "WebSocket".into(), move |this, _, _| {
            if let Some(live) = id.and_then(|id| this.streams.get(&id)).and_then(|s| s.live.as_ref()) {
                live.send(crate::model::expand(&text, &vars));
            }
        }, window, cx);
    }

    fn inherited(&self, cx: &mut Context<Self>) -> (Vec<Div>, bool) {
        let Some(endpoint) = self.endpoint() else { return (vec![], false) };
        let mut rows = vec![];
        let muted = cx.theme().muted_foreground;
        let auth = self.auth_draft(Whose::Request, cx).auth;
        if !matches!(auth.kind, AuthKind::Inherit | AuthKind::None) {
            let source = if self.auth.kind == AuthKind::Inherit {
                self.ws.auth_from(&endpoint.folder).map(|(folder, _)| folder).unwrap_or_default()
            } else { t("当前请求").to_string() };
            let header = if auth.kind == AuthKind::Key { auth.name } else { "Authorization".into() };
            rows.push(line(cx).text_color(muted)
                .child(div().flex_1().min_w_0().truncate().child(format!("{header}   ••••••")))
                .child(format!("{} · {}", source, t(auth.kind.label())))
                .child(Button::new("edit-auth").ghost().xsmall().label(t("鉴权")).on_click(cx.listener(|this, _, _, cx| {
                    this.req_tab = ReqTab::Auth;
                    cx.notify();
                }))));
        }
        let own = pairs(&self.headers, cx);
        let mut seen = std::collections::HashSet::new();
        let mut typed = false;
        for (folder, group) in self.ws.chain(&endpoint.folder) {
            let mut names = vec![];
            for h in &group.headers {
                let name = h.name.trim().to_ascii_lowercase();
                if name.is_empty() || seen.contains(&name) { continue }
                names.push(name.clone());
                let local = own.iter().find(|p| p.name.trim().eq_ignore_ascii_case(&name));
                let state = match local {
                    Some(p) if p.on => t("已覆盖"),
                    Some(_) => t("已禁用"),
                    None if h.on => t("继承"),
                    None => t("分组已停用"),
                };
                typed |= local.is_none() && h.on && is_type(&name);
                let value = if crate::model::is_secret(&name) || name.contains("authorization") || name.contains("cookie") { "••••••" } else { &h.value };
                let key = rows.len();
                let target = folder.to_string();
                let mut row = line(cx).text_color(muted)
                    .child(div().flex_1().min_w_0().truncate().child(format!("{}   {}", h.name, value)))
                    .child(Button::new(("header-origin", key)).ghost().xsmall().label(folder.to_string()).tooltip(t("分组设置"))
                        .on_click(cx.listener(move |this, _, window, cx| this.settings_dialog(target.clone(), window, cx))))
                    .child(state);
                if local.is_none() && h.on {
                    for (on, label) in [(false, "禁用"), (true, "覆盖")] {
                        let mut pair = h.clone();
                        pair.on = on;
                        if !on { pair.value.clear() }
                        row = row.child(Button::new((label, key)).ghost().xsmall().label(t(label)).on_click(cx.listener(move |this, _, window, cx| {
                            let row = this.header_row(&pair, window, cx);
                            if on { row.value.update(cx, |s, cx| s.focus(window, cx)); }
                            this.headers.push(row);
                            this.touch(cx);
                        })));
                    }
                } else if local.is_some_and(|p| !p.on && p.value.is_empty()) {
                    row = row.child(Button::new(("restore", key)).ghost().xsmall().label(t("恢复继承")).on_click(cx.listener(move |this, _, _, cx| {
                        this.headers.retain(|r| r.on || !r.value.read(cx).value().is_empty() || !r.name.read(cx).value().trim().eq_ignore_ascii_case(&name));
                        this.touch(cx);
                    })));
                }
                rows.push(row);
            }
            seen.extend(names);
        }
        (rows, typed)
    }

    pub fn table(&self, kind: Rows, cx: &mut Context<Self>) -> impl IntoElement {
        let (rows, id) = match kind {
            Rows::Params => (&self.params, "params"),
            Rows::Headers => (&self.headers, "headers"),
            Rows::Form => (&self.form, "form"),
            Rows::Group => (&self.group_form.headers, "group-headers"),
        };
        let mono = cx.theme().mono_font_family.clone();
        let multipart = kind == Rows::Form && self.kind == BodyKind::Multipart;
        let (inherited, typed) = if kind == Rows::Headers { self.inherited(cx) } else { (vec![], false) };
        let added = self.auto_type(cx).filter(|_| kind == Rows::Headers && !typed);
        let view = cx.entity();
        let vars = Rc::new(self.vars());
        v_flex()
            .id(id)
            .size_full()
            .overflow_y_scroll()
            .children(added.map(|mime| line(cx).text_color(cx.theme().muted_foreground).child(div().flex_1().min_w_0().truncate().child(tf("自动带上 Content-Type: {}", &[mime])))))
            .children(inherited)
            .children(rows.iter().map(|row| {
                let key = row.id;
                let value = if row.file {
                    let path = row.value.read(cx).value();
                    let label = if path.is_empty() { t("选择文件") } else { short(&path) };
                    let tip = if path.is_empty() { label.clone() } else { path };
                    Button::new(("file", key)).outline().small().max_w_full().icon(Glyph::File).label(label).tooltip(tip).on_click(cx.listener(move |this, _, window, cx| this.pick_files(Some(key), window, cx))).into_any_element()
                } else {
                    let options = if kind.headers() { hints::values(&row.name.read(cx).value()) } else { vec![] };
                    let menu = (!options.is_empty()).then(|| choices(("value-choices", key), t("常用的值"), options, &row.value));
                    hints::marked(Input::new(&row.value), &vars).appearance(false).small().list(&row.picks).when_some(menu, |e, menu| e.suffix(menu)).into_any_element()
                };
                let menu = kind.headers().then(|| choices(("name-choices", key), t("常用的请求头"), hints::names(), &row.name));
                let name = hints::marked(Input::new(&row.name), &vars).appearance(false).small().list(&row.names).when_some(menu, |e, menu| e.suffix(menu));
                line(cx)
                    .id((id, key))
                    .child(Checkbox::new(("on", key)).accessibility_label(t("启用这一行")).checked(row.on).on_change(cx.listener(move |this, on, _, cx| {
                        if let Some(row) = this.rows(kind).iter_mut().find(|r| r.id == key) {
                            row.on = *on;
                        }
                        this.touch(cx);
                    })))
                    .child(
                        h_flex()
                            .flex_1()
                            .min_w_0()
                            .font_family(mono.clone())
                            .when(!row.on, |e| e.opacity(0.5))
                            .child(div().w(relative(0.4)).child(name))
                            .child(div().flex_1().min_w_0().overflow_hidden().child(value)),
                    )
                    .children(multipart.then(|| Self::field_menu(view.clone(), row)))
                    .child(Button::new(("remove", key)).ghost().xsmall().icon(IconName::Close).accessibility_label(t("删除这一行")).on_click(cx.listener(move |this, _, _, cx| {
                        this.rows(kind).retain(|r| r.id != key);
                        this.touch(cx);
                    })))
            }))
            .child(h_flex().py_2().pl(px(2.)).gap_1().child(Button::new("add").ghost().small().icon(IconName::Plus).label(match kind {
                Rows::Params => t("添加参数"),
                Rows::Headers | Rows::Group => t("添加请求头"),
                Rows::Form => t("添加字段"),
            }).on_click(cx.listener(move |this, _, window, cx| {
                let blank = Pair::new("", "");
                let row = if kind.headers() { this.header_row(&blank, window, cx) } else { this.row(&blank, window, cx) };
                row.name.update(cx, |s, cx| s.focus(window, cx));
                this.rows(kind).push(row);
                cx.notify();
            })))
            .children(multipart.then(|| Button::new("add-file").ghost().small().icon(Glyph::File).label(t("添加文件")).on_click(cx.listener(|this, _, window, cx| this.pick_files(None, window, cx))))))
    }

    fn assert_table(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let mono = cx.theme().mono_font_family.clone();
        let checks = match self.shown() {
            Some(Exchange::Done(outcome)) => outcome.checks.as_slice(),
            _ => &[],
        };
        v_flex()
            .id("asserts")
            .size_full()
            .overflow_y_scroll()
            .children(self.asserts.iter().map(|row| {
                let key = row.id;
                let current = Assert { source: row.source.read(cx).value().to_string(), op: row.op, expect: row.expect.read(cx).value().to_string() };
                // 改过的断言不沿用旧结果
                let (mark, color) = match checks.iter().find(|(a, _)| *a == current) {
                    Some((_, c)) if c.ok => ("✓", cx.theme().green),
                    Some(_) => ("✕", cx.theme().red),
                    None => ("·", cx.theme().muted_foreground),
                };
                line(cx)
                    .id(("assert", key))
                    .child(div().w(px(16.)).text_center().text_color(color).child(mark))
                    .child(div().flex_1().min_w_0().font_family(mono.clone()).child(Input::new(&row.source).appearance(false).small()))
                    .child(div().w(px(96.)).child(picker(("op", key), None, None, Op::ALL.map(|o| t(o.label())).to_vec(), row.op as usize, cx, move |this, ix, _, cx| {
                        if let Some(row) = this.asserts.iter_mut().find(|r| r.id == key) {
                            row.op = Op::ALL[ix];
                        }
                        this.touch(cx);
                    })))
                    .child(div().flex_1().min_w_0().font_family(mono.clone()).when(row.op.expects(), |e| e.child(Input::new(&row.expect).appearance(false).small())))
                    .child(Button::new(("remove-assert", key)).ghost().xsmall().icon(IconName::Close).accessibility_label(t("删除断言")).on_click(cx.listener(move |this, _, _, cx| {
                        this.asserts.retain(|r| r.id != key);
                        this.touch(cx);
                    })))
            }))
            .child(h_flex().py_2().pl(px(2.)).child(Button::new("add-assert").ghost().small().icon(IconName::Plus).label(t("添加断言")).on_click(cx.listener(|this, _, window, cx| {
                let row = this.assert_row(&Assert { source: "status".into(), op: Op::Eq, expect: "200".into() }, window, cx);
                this.asserts.push(row);
                this.touch(cx);
            }))))
            .child(
                v_flex()
                    .px_3()
                    .pb_3()
                    .gap_1()
                    .text_color(cx.theme().muted_foreground)
                    .child(t("取值可以写 status、time、body、header:名称，或 $.data[0].id 这样的 JSON 路径。"))
                    .child(t("类型写 string、number、boolean、array、object 或 null；长度可以写 3，也可以写 >0 这样的比较。"))
                    .child(t("在响应体里右键一个值，可以直接生成断言。")),
            )
    }

    /// 从响应里取值存成变量。
    fn extract_table(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let (mono, muted) = (cx.theme().mono_font_family.clone(), cx.theme().muted_foreground);
        let extracted = match self.shown() {
            Some(Exchange::Done(outcome)) => outcome.extracted.as_slice(),
            _ => &[],
        };
        v_flex()
            .id("extracts")
            .size_full()
            .overflow_y_scroll()
            .children(self.extracts.iter().map(|row| {
                let key = row.id;
                let current = Extract { name: row.name.read(cx).value().trim().into(), source: row.source.read(cx).value().to_string() };
                let (mark, color) = match extracted.iter().find(|x| x.rule == current) {
                    Some(x) if x.value.is_some() => ("✓", cx.theme().green),
                    Some(_) => ("✕", cx.theme().red),
                    None => ("·", muted),
                };
                line(cx)
                    .id(("extract", key))
                    .child(div().w(px(16.)).text_center().text_color(color).child(mark))
                    .child(div().flex_1().min_w_0().font_family(mono.clone()).child(Input::new(&row.source).appearance(false).small().aria_label(t("取值"))))
                    .child(div().px_1().text_color(muted).child("→"))
                    .child(div().flex_1().min_w_0().font_family(mono.clone()).child(Input::new(&row.name).appearance(false).small().aria_label(t("变量名"))))
                    .child(Button::new(("remove-extract", key)).ghost().xsmall().icon(IconName::Close).accessibility_label(t("删除提取规则")).on_click(cx.listener(move |this, _, _, cx| {
                        this.extracts.retain(|r| r.id != key);
                        this.touch(cx);
                    })))
            }))
            .child(h_flex().py_2().pl(px(2.)).child(Button::new("add-extract").ghost().small().icon(IconName::Plus).label(t("添加提取规则")).on_click(cx.listener(|this, _, window, cx| {
                let row = this.extract_row(&Extract { name: "token".into(), source: "$.token".into() }, window, cx);
                row.source.update(cx, |s, cx| s.focus(window, cx));
                this.extracts.push(row);
                this.touch(cx);
            }))))
            .child(
                v_flex()
                    .px_3()
                    .pb_3()
                    .gap_1()
                    .text_color(muted)
                    .child(t("收到响应后，把取到的值存进当前环境的变量，别的请求写 {{变量名}} 就能用。取值的写法和断言一样。"))
                    .child(t("名称里带 token、password、secret、key 的存进系统钥匙串，其他的写进环境文件。")),
            )
    }

    /// 只对这个请求生效的设置。
    fn options_form(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let general = self.settings.network.timeout;
        let general = if general == 0 { t("留空就用设置里的：一直等。填 0 表示一直等。") } else { tf("留空就用设置里的 {} 秒。填 0 表示一直等。", &[&general.to_string()]).into() };
        v_flex()
            .p_4()
            .gap_4()
            .child(
                v_flex()
                    .gap_1()
                    .child(h_flex().child(Checkbox::new("follow").label(t("跟随重定向")).checked(!self.stay).on_change(cx.listener(|this, on: &bool, _, cx| {
                        this.stay = !*on;
                        this.touch(cx);
                    }))))
                    .child(div().text_color(muted).child(t("最多 10 次，每一次都列在“实际请求”里。关掉就直接显示 3xx 响应。"))),
            )
            .child(
                v_flex()
                    .gap_1()
                    .child(h_flex().gap_2().child(t("超时时间")).child(div().w(px(90.)).child(Input::new(&self.timeout).small().aria_label(t("超时时间")))).child(t("秒")))
                    .child(div().text_color(muted).child(general)),
            )
    }

    /// 编辑鉴权的表单，请求和分组设置共用。
    pub fn auth_form(&self, whose: Whose, cx: &mut Context<Self>) -> Div {
        let muted = cx.theme().muted_foreground;
        let vars = Rc::new(self.vars());
        let form = match whose {
            Whose::Request => &self.auth,
            Whose::Group => &self.group_form.auth,
        };
        let (kind, code) = (form.kind, form.grant == Grant::Code);
        let (name, secret) = match kind {
            AuthKind::Inherit | AuthKind::None => (None, None),
            AuthKind::Bearer => (None, Some(t("令牌"))),
            AuthKind::Basic => (Some(t("用户名")), Some(t("密码"))),
            AuthKind::Key => (Some(t("请求头名称")), Some(t("密钥"))),
            AuthKind::OAuth2 => (Some(t("客户端 ID")), Some(t("客户端密钥"))),
        };
        let field = |label: SharedString, input: Input| v_flex().gap_1().child(div().text_color(muted).child(label.clone())).child(input.aria_label(label));
        let plain = |label: SharedString, state: &Entity<input::InputState>| field(label, hints::marked(Input::new(state), &vars));
        let reveal = Button::new("reveal").ghost().xsmall().icon(if form.reveal { IconName::EyeOff } else { IconName::Eye }).tooltip(if form.reveal { t("隐藏") } else { t("显示") }).on_click(cx.listener(move |this, _, window, cx| {
            let form = this.auth_form_mut(whose);
            form.reveal = !form.reveal;
            let (masked, state) = (!form.reveal, form.secret.clone());
            state.update(cx, |s, cx| s.set_masked(masked, window, cx));
            hints::mark(&state, cx);
            cx.notify();
        }));
        let hint = match kind {
            AuthKind::Inherit => {
                let folder = match whose {
                    Whose::Request => self.endpoint().map(|e| e.folder.clone()).unwrap_or_default(),
                    Whose::Group => self.group_form.folder.rsplit_once('/').map(|(parent, _)| parent.to_string()).unwrap_or_default(),
                };
                if folder.is_empty() && whose == Whose::Request {
                    t("未分类的请求没有分组设置。先在接口编辑窗口填写分组，或将请求拖入分组。")
                } else {
                    match self.ws.auth_from(&folder) {
                        Some((group, kind)) => tf("用分组“{}”设置的鉴权：{}。", &[&group, &t(kind.label())]).into(),
                        None => t("分组没有设置鉴权，所以不带。右键左侧的分组，在“分组设置”里可以统一设置。"),
                    }
                }
            }
            AuthKind::None => t("这个请求不带鉴权信息。"),
            _ => t("可以用 {{变量}} 引用。直接填写的密钥存进系统钥匙串，不会写进集合文件。"),
        };
        let oauth = kind == AuthKind::OAuth2;
        v_flex()
            .gap_4()
            .max_w(px(560.))
            .child(h_flex().child(segments("auth-kind", kind as usize, AuthKind::ALL.map(|k| t(k.label())), cx).small().on_click(cx.listener(move |this, ix: &usize, _, cx| {
                this.auth_form_mut(whose).kind = AuthKind::ALL[*ix];
                this.touch(cx);
            }))))
            .when(oauth, |e| {
                e.child(h_flex().child(segments("grant", form.grant as usize, [t("客户端凭证"), t("授权码，在浏览器里登录")], cx).small().on_click(cx.listener(move |this, ix: &usize, _, cx| {
                    this.auth_form_mut(whose).grant = if *ix == 0 { Grant::Client } else { Grant::Code };
                    this.touch(cx);
                }))))
                .when(code, |e| e.child(plain(t("授权地址"), &form.auth_url)))
                .child(plain(t("令牌地址"), &form.token_url))
            })
            .children(name.map(|label| field(label, hints::marked(Input::new(&form.name), &vars).list(&form.name_picks))))
            .children(secret.map(|label| field(label, hints::marked(Input::new(&form.secret), &vars).list(&form.secret_picks).suffix(reveal))))
            .when(oauth, |e| {
                e.child(plain(t("权限范围"), &form.scope))
                    .child(h_flex().child(Checkbox::new("oauth-basic").label(t("把客户端 ID 和密钥放在请求头里")).checked(form.basic).on_change(cx.listener(move |this, on: &bool, _, cx| {
                        this.auth_form_mut(whose).basic = *on;
                        this.touch(cx);
                    }))))
                    .when(code, |e| {
                        let address = oauth::callback(form.port.read(cx).value().parse().unwrap_or_default());
                        e.child(plain(t("回调端口"), &form.port)).child(div().text_color(muted).child(tf("在服务端登记这个回调地址：{}", &[&address])))
                    })
            })
            .children(self.token_row(whose, cx))
            .child(div().text_color(muted).child(hint))
            .when(whose == Whose::Group && kind == AuthKind::Bearer, |e| e.child(self.refresh_form(cx)))
            .when(whose == Whose::Request, |e| {
                let Some(folder) = self.endpoint().map(|e| e.folder.clone()).filter(|s| !s.is_empty()) else { return e };
                let mut folders = vec![folder.clone()];
                if let Some((source, _)) = self.ws.auth_from(&folder).filter(|(f, _)| *f != folder) {
                    folders.push(source);
                }
                e.child(h_flex().gap_2().children(folders.into_iter().enumerate().map(|(ix, folder)| {
                    Button::new(("edit-group", ix)).outline().small().label(tf("分组设置 · {}", &[&folder]))
                        .on_click(cx.listener(move |this, _, window, cx| this.settings_dialog(folder.clone(), window, cx)))
                })))
            })
    }

    fn refresh_form(&self, cx: &mut Context<Self>) -> Div {
        let config = &self.group_form.actions;
        let mut paths = vec![String::new()];
        let mut names = vec![t("选择登录接口")];
        for saved in &self.ws.endpoints {
            if saved.endpoint.protocol == Protocol::Http && !saved.path.is_empty() && saved.endpoint.auth.kind != AuthKind::OAuth2 {
                paths.push(saved.path.clone());
                names.push(format!("{}  {}", saved.endpoint.method, saved.path).into());
            }
        }
        let selected = paths.iter().position(|p| *p == config.login).unwrap_or(0);
        v_flex().gap_2()
            .child(Checkbox::new("auto-refresh").label(t("自动刷新令牌")).checked(config.refresh).on_change(cx.listener(|this, on, _, cx| {
                this.group_form.actions.refresh = *on;
                cx.notify();
            })))
            .when(config.refresh, |form| form
                .child(picker("login", None, None, names, selected, cx, move |this, ix, _, cx| {
                    this.group_form.actions.login = paths[ix].clone();
                    cx.notify();
                }))
                .child(t("令牌提取路径"))
                .child(Input::new(&self.group_form.token_path).aria_label(t("令牌提取路径")))
                .child(div().text_color(cx.theme().muted_foreground).child(t("令牌请填 {{token}}。仅 GET、HEAD、OPTIONS 在令牌为空或 HTTP / JSON code 为 401 时登录一次。只读环境不自动登录。"))))
    }

    pub fn script_editors(&self, group: bool, cx: &mut Context<Self>) -> Div {
        let (before, after) = if group { (&self.group_form.before, &self.group_form.after) } else { (&self.before, &self.after) };
        let allowed = self.settings.project().is_some_and(|p| p.allow_scripts);
        let editor = |state: &Entity<EditorState>, label| v_flex().gap_1().child(t(label))
            .child(div().h(px(154.)).border_1().border_color(cx.theme().border).rounded(cx.theme().radius).overflow_hidden()
                .child(Editor::new(state).font(self.code_font(cx)).appearance(false).h_full().aria_label(t(label))));
        v_flex().gap_3()
            .child(if group { t("分组脚本 · 仅本机") } else { t("JavaScript · 同步执行") })
            .when(!group, |e| e.child(Checkbox::new("trust").label(t("信任此项目的脚本，允许读取和修改环境变量")).checked(allowed)
                .on_change(cx.listener(|this, on, _, cx| {
                    if let Some(p) = this.settings.project_mut() { p.allow_scripts = *on; }
                    this.touch(cx);
                }))))
            .child(div().text_color(cx.theme().muted_foreground).child(t("前置脚本从外层分组到请求，后置脚本顺序相反。请勿写入或打印密钥。")))
            .child(editor(before, "前置脚本"))
            .child(div().text_color(cx.theme().muted_foreground).child("rt.request.headers.set('X-Time', Date.now())"))
            .child(editor(after, "后置脚本"))
            .child(div().text_color(cx.theme().muted_foreground).child("console.log(rt.response.status)"))
            .when(!group, |e| e.children(self.current.and_then(|id| self.script_log.get(&id)).filter(|s| !s.is_empty()).map(|s| div().p_2().bg(cx.theme().muted).child(s.clone()))))
    }

    /// OAuth 2.0 的令牌现在怎么样，以及获取和清除。
    fn token_row(&self, whose: Whose, cx: &mut Context<Self>) -> Option<Div> {
        let draft = self.auth_draft(whose, cx);
        if draft.auth.kind != AuthKind::OAuth2 {
            return None;
        }
        // 还没填完整的不算出错，点获取时再说
        let plan = self.plan(&draft, &self.vars()).ok().flatten();
        let token = plan.as_ref().and_then(|plan| plan.saved());
        let busy = self.login.is_some();
        let state = match &token {
            _ if busy && draft.oauth.grant == Grant::Code => t("在浏览器里登录，完成后会自动回来"),
            _ if busy => t("正在获取令牌"),
            None if draft.oauth.grant == Grant::Client => t("还没有令牌，发送时自动获取"),
            None => t("还没有令牌"),
            Some(token) if !token.fresh() => if token.renewable() || draft.oauth.grant == Grant::Client { t("令牌已过期，发送时自动刷新") } else { t("令牌已过期，需要重新登录") },
            Some(token) => match token.expires.and_then(|at| chrono::DateTime::from_timestamp(at, 0)) {
                Some(at) => tf("令牌可用，{} 到期", &[&at.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M").to_string()]).into(),
                None => t("令牌可用"),
            },
        };
        let row = h_flex()
            .gap_2()
            .flex_wrap()
            .child(Button::new("fetch-token").outline().small().map(|b| if busy { b.icon(Spinner::new()).label(t("取消")) } else { b.label(t("获取令牌")) }).on_click(cx.listener(move |this, _, window, cx| this.fetch_token(whose, window, cx))))
            .children(plan.filter(|_| token.is_some() && !busy).map(|plan| {
                Button::new("forget-token").ghost().small().label(t("清除令牌")).on_click(cx.listener(move |_, _, _, cx| {
                    plan.forget();
                    cx.notify();
                }))
            }))
            .child(div().text_color(cx.theme().muted_foreground).child(state));
        Some(row)
    }
}

/// 输入框右边的下拉按钮，选一项就换掉整个内容。
fn choices(id: (&'static str, usize), tip: SharedString, options: Vec<&'static str>, target: &Entity<input::InputState>) -> impl IntoElement + use<> {
    let target = target.clone();
    Button::new(id).ghost().xsmall().icon(IconName::ChevronDown).tooltip(tip).dropdown_menu(move |menu, _, _| {
        options.iter().fold(menu.scrollable(true).max_h(px(320.)).max_w(px(460.)), |menu, option| {
            let (target, option) = (target.clone(), *option);
            menu.item(PopupMenuItem::new(option).on_click(move |_, window, cx| target.update(cx, |s, cx| s.replace_all(option, window, cx))))
        })
    })
}

/// 路径的最后一段。
fn short(path: &str) -> SharedString {
    path.rsplit(['/', '\\']).next().unwrap_or(path).to_string().into()
}

/// 表格里的一行。
fn line(cx: &App) -> Div {
    h_flex().h(px(36.)).flex_shrink_0().pl_3().pr_2().gap_1().border_b_1().border_color(cx.theme().border)
}

pub fn phase_name(phase: Phase) -> SharedString {
    match phase {
        Phase::Redirect => t("重定向"),
        Phase::Retry => t("重连"),
        Phase::Dns => "DNS".into(),
        Phase::Tcp => "TCP".into(),
        Phase::Tls => "TLS".into(),
        Phase::Send => t("发送"),
        Phase::Wait => t("等待"),
        Phase::Download => t("下载"),
    }
}

pub fn phase_color(phase: Phase, status: u16, cx: &App) -> Hsla {
    match phase {
        Phase::Redirect | Phase::Retry => cx.theme().yellow,
        Phase::Wait => cx.theme().muted_foreground.opacity(0.35),
        Phase::Download => status_color(status, cx),
        _ => theme::accent(cx.theme()),
    }
}

/// 两块面板之间只画一小段把手，不画贯穿的分隔线。
fn grip() -> ResizeHandleRenderer {
    Rc::new(|handle, _, cx| {
        let color = if handle.is_active() { theme::accent(cx.theme()) } else { cx.theme().sidebar_accent };
        Some(div().absolute().top(relative(0.5)).mt(px(-18.)).h(px(36.)).w(px(3.)).left(px(2.)).rounded_full().bg(color).into_any_element())
    })
}
