//! 外壳：标题栏、侧边栏、命令面板和弹窗，以及各页共用的小部件。

use crate::{
    app::*,
    i18n::{t, tf, tr},
    import,
    model::{Endpoint, Protocol},
    theme,
};
use gpui_kit::{
    assets::IconName as Glyph,
    component::{
        button::{Button, ButtonVariants as _},
        command::{Command, CommandItem, CommandState},
        dialog::DialogButtonProps,
        input::{Editor, EditorState, Input, InputState},
        list::ListItem,
        menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenuItem},
        tab::{Tab, TabBar},
        tree::tree,
        *,
    },
    prelude::FluentBuilder as _,
    *,
};
use std::{cell::Cell, rc::Rc};

impl Render for Roundtrip {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let (shell, text) = (theme.sidebar, theme.foreground);
        // 字体名用主题解析过的：系统字体在那里已经换成真实的名字
        let font = Font { family: theme.font_family.clone(), ..theme::font(&self.settings.ui, false, true, &self.fonts) };
        let content = match self.page {
            Page::Request if self.current.is_some() => self.request_page(cx).into_any_element(),
            Page::Request => {
                let content = self.nothing_open(cx).into_any_element();
                self.sheet(content, cx).into_any_element()
            },
            Page::Tests => {
                let content = self.tests_page(cx).into_any_element();
                self.sheet(content, cx).into_any_element()
            },
            Page::Envs => {
                let content = self.envs_page(cx).into_any_element();
                self.sheet(content, cx).into_any_element()
            },
            Page::Settings => {
                let content = self.settings_page(cx).into_any_element();
                self.sheet(content, cx).into_any_element()
            },
        };
        v_flex()
            .size_full()
            .font(font)
            .text_size(px(self.settings.ui.size))
            .bg(shell)
            .text_color(text)
            .on_action(cx.listener(|this, _: &SendRequest, window, cx| {
                if this.page == Page::Request {
                    this.send(window, cx)
                }
            }))
            .on_action(cx.listener(|this, _: &OpenPalette, window, cx| this.open_palette(window, cx)))
            .on_action(cx.listener(|this, _: &NewRequest, window, cx| this.edit_dialog(None, window, cx)))
            .on_action(cx.listener(|this, _: &CloseTab, window, cx| {
                if let Some(id) = this.current.filter(|_| this.page == Page::Request) {
                    this.close(id, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &OpenSettings, _, cx| this.go(Page::Settings, cx)))
            .child(self.title_bar(cx))
            .child(h_flex().flex_1().min_h_0().items_stretch().when(self.settings.sidebar, |e| e.child(self.side(cx))).child(content))
    }
}

impl Roundtrip {
    pub fn go(&mut self, page: Page, cx: &mut Context<Self>) {
        self.page = page;
        cx.notify();
    }

    /// 除请求页以外，内容放在一整块浮起的面板里。
    fn sheet(&self, content: impl IntoElement, cx: &App) -> Div {
        div().flex_1().min_w_0().p_2().pt(px(1.)).when(self.settings.sidebar, |e| e.pl_0()).child(panel(cx).size_full().child(content))
    }

    fn nothing_open(&self, cx: &mut Context<Self>) -> impl IntoElement {
        empty(t("没有打开的请求"), tf("从左侧选一个、新建，或者按 {} 粘贴 cURL 命令。", &[if cfg!(target_os = "macos") { "⌘V" } else { "Ctrl+V" }]), cx)
            .child(Button::new("empty-new").primary().mt_3().label(t("新建请求")).on_click(cx.listener(|this, _, window, cx| this.edit_dialog(None, window, cx))))
    }

    fn title_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let selected = self.open.iter().position(|id| Some(*id) == self.current && self.page == Page::Request);
        let tabs = self.open.iter().filter_map(|&id| {
            let endpoint = self.ws.get(id)?;
            Some(
                Tab::new()
                    .aria_label(endpoint.name.clone())
                    .child(h_flex().min_w_0().gap_2().child(badge(endpoint.badge(), cx).flex_shrink_0()).child(div().min_w_0().truncate().child(endpoint.name.clone())))
                    .suffix(div().pr_1().child(
                        Button::new(("close", id)).ghost().xsmall().icon(IconName::Close).accessibility_label(tf("关闭 {}", &[&endpoint.name])).on_click(cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.close(id, window, cx);
                        })),
                    )),
            )
        });
        let envs: Vec<SharedString> = self.ws.envs.iter().map(|e| e.name.clone().into()).collect();
        // 不要整条灰底，只让当前标签浮起来
        let bar = TabBar::new("open-requests").segmented().bg(cx.theme().transparent).max_w_full().max_width(px(240.)).track_scroll(&self.tab_scroll).on_click(cx.listener(|this, at: &usize, window, cx| {
            if let Some(&id) = this.open.get(*at) {
                this.select(id, window, cx);
            }
        }));
        // 标题栏里按下鼠标会被系统当成拖动窗口，要先拦住，按钮才收得到点击
        let hold = |button: Button| div().flex_shrink_0().on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation()).child(button);
        TitleBar::new().h(px(44.)).bg(cx.theme().sidebar).border_b_0().child(
            h_flex()
                .flex_1()
                .w_0()
                .min_w_0()
                .gap_2()
                .pr_2()
                .child(hold(Button::new("sidebar").ghost().small().icon(Glyph::PanelLeft).tooltip(t("显示或隐藏侧边栏")).on_click(cx.listener(|this, _, _, cx| {
                    this.settings.sidebar = !this.settings.sidebar;
                    this.touch(cx);
                }))))
                .child(div().flex_1().w_0().min_w_0().overflow_hidden().flex().when(!self.open.is_empty(), |e| e.child(bar.selected_index(selected.unwrap_or(usize::MAX)).children(tabs))))
                .child(hold(Button::new("palette").ghost().small().icon(Glyph::Search).tooltip(t("搜索和命令")).on_click(cx.listener(|this, _, window, cx| this.open_palette(window, cx)))))
                .child(picker("env", Some(t("当前环境")), None, envs, self.env_index(), cx, |this, ix, window, cx| this.set_env(ix, window, cx))),
        )
    }

    fn side(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let nav = |id: &'static str, page: Page, icon: Glyph, label: SharedString, cx: &mut Context<Self>| {
            let active = self.page == page;
            h_flex()
                .id(id)
                .role(Role::Button)
                .aria_label(label.clone())
                .h(px(30.))
                .px_2()
                .gap_2()
                .rounded(cx.theme().radius)
                .cursor_pointer()
                .hover(|e| e.bg(cx.theme().accent))
                .when(active, |e| e.bg(cx.theme().sidebar_accent).font_weight(FontWeight::SEMIBOLD))
                .child(Icon::new(icon).size_4().text_color(if active { cx.theme().foreground } else { cx.theme().muted_foreground }))
                .child(label)
                .on_click(cx.listener(move |this, _, _, cx| this.go(page, cx)))
        };
        let tool = |id: &'static str, icon: Glyph, tip: SharedString| Button::new(id).ghost().small().icon(icon).tooltip(tip);
        v_flex()
            .w(px(228.))
            .flex_shrink_0()
            .h_full()
            .px_2()
            .pb_2()
            .child(nav("nav-requests", Page::Request, Glyph::ArrowRightLeft, t("请求"), cx))
            .child(nav("nav-tests", Page::Tests, Glyph::CheckCheck, t("测试"), cx))
            .child(nav("nav-envs", Page::Envs, Glyph::Braces, t("环境变量"), cx))
            .child(
                h_flex()
                    .mt_3()
                    .mb_1()
                    .gap(px(2.))
                    .child(div().flex_1().min_w_0().child(Input::new(&self.filter).small().cleanable(true).aria_label(t("筛选"))))
                    .child(tool("history", Glyph::RotateCcwClock, t("历史记录")).selected(self.show_history).on_click(cx.listener(|this, _, _, cx| {
                        this.show_history = !this.show_history;
                        cx.notify();
                    })))
                    .child(tool("import", Glyph::Import, t("导入")).on_click(cx.listener(|this, _, window, cx| this.import_dialog(window, cx))))
                    .child(tool("new", Glyph::Plus, t("新建请求")).on_click(cx.listener(|this, _, window, cx| this.edit_dialog(None, window, cx)))),
            )
            .child(div().flex_1().min_h_0().child(if self.show_history { self.history_list(cx).into_any_element() } else { self.tree(cx).into_any_element() }))
            .child(div().mt_2().pt_2().border_t_1().border_color(cx.theme().border).child(nav("nav-settings", Page::Settings, Glyph::Settings2, t("设置"), cx)))
    }

    fn history_list(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let small = px(self.settings.ui.size - 1.);
        let visits: Vec<_> = self.history.iter().enumerate().filter(|(_, visit)| self.found(visit.id, cx)).collect();
        let hint = if self.history.is_empty() {
            Some(t("发送过的请求会出现在这里。"))
        } else if visits.is_empty() {
            Some(t("没有匹配的请求。"))
        } else {
            None
        };
        let view = cx.entity();
        v_flex().id("history-list").size_full().overflow_y_scroll().children(hint.map(|hint| div().p_2().text_color(muted).child(hint))).children(visits.into_iter().map(|(ix, visit)| {
            let (id, view) = (visit.id, view.clone());
            let (label, color) = match visit.result {
                Ok(status) => (status.to_string().into(), status_color(status, cx)),
                Err(()) => (t("失败"), cx.theme().red),
            };
            h_flex()
                .id(("visit", ix))
                .h(px(28.))
                .flex_shrink_0()
                .px_2()
                .gap_2()
                .rounded(cx.theme().radius)
                .cursor_pointer()
                .hover(|e| e.bg(cx.theme().accent))
                .child(div().w(px(32.)).text_size(small).text_color(color).child(label))
                .child(div().flex_1().min_w_0().truncate().child(visit.name.clone()))
                .child(div().text_size(small).text_color(muted).child(visit.at.clone()))
                .on_click(cx.listener(move |this, _, window, cx| this.select(id, window, cx)))
                .context_menu(move |menu, _, cx| Self::side_menu(&view, id, menu, cx))
        }))
    }

    fn tree(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let view = cx.entity();
        let size = self.settings.ui.size;
        if self.ws.endpoints.is_empty() {
            return div().p_2().text_color(cx.theme().muted_foreground).child(t("还没有接口。")).into_any_element();
        }
        if self.tree.read(cx).entry(0).is_none() {
            return div().p_2().text_color(cx.theme().muted_foreground).child(t("没有匹配的请求。")).into_any_element();
        }
        let target = view.clone();
        tree(&self.tree, move |ix, entry, _, _, cx| {
            let item = entry.item();
            let row = ListItem::new(ix).h(px(28.)).px_2().rounded(cx.theme().radius);
            let id: usize = item.id.parse().unwrap_or(0);
            let this = view.read(cx);
            let Some(endpoint) = this.ws.get(id).filter(|_| !entry.is_folder()) else {
                let view = view.clone();
                // 分组只负责展开收起，选中行仍然留给当前接口
                let keep = move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
                    let view = view.clone();
                    cx.defer(move |cx| view.update(cx, |this, cx| this.mark_tree(cx)));
                };
                return row.text_size(px(size - 1.)).on_click(keep).child(div().text_color(cx.theme().muted_foreground).truncate().child(item.label.clone()));
            };
            let active = this.current == Some(id) && this.page == Page::Request;
            let label = badge(endpoint.badge(), cx);
            let view = view.clone();
            row.text_size(px(size))
                .when(active, |item| item.bg(cx.theme().sidebar_accent))
                .child(h_flex().gap_2().child(div().w(px(46.)).flex_shrink_0().child(label)).child(div().flex_1().min_w_0().truncate().child(endpoint.name.clone())))
                .on_click(move |_, window, cx| view.update(cx, |this, cx| this.select(id, window, cx)))
        })
        .context_menu(move |_, entry, menu, _, cx| match entry.item().id.parse() {
            Ok(id) if !entry.is_folder() => Self::side_menu(&target, id, menu, cx),
            _ => menu,
        })
        .into_any_element()
    }

    // ---- 命令面板 ----

    pub fn open_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        type Act = Rc<dyn Fn(&mut Roundtrip, &mut Window, &mut Context<Roundtrip>)>;
        let mut entries: Vec<(SharedString, Glyph, Act)> = vec![];
        // 接口排在最前面，和 entries 的开头一一对应
        let vars = self.vars();
        let words: Rc<Vec<SharedString>> = Rc::new(self.ws.endpoints.iter().map(|e| Self::search_text(&e.endpoint, &vars).into()).collect());
        for saved in &self.ws.endpoints {
            let id = saved.id;
            entries.push((format!("{}  {}", saved.endpoint.badge(), saved.endpoint.name).into(), Glyph::ArrowRightLeft, Rc::new(move |this, window, cx| this.select(id, window, cx))));
        }
        entries.push((t("新建请求"), Glyph::Plus, Rc::new(|this, window, cx| this.edit_dialog(None, window, cx))));
        entries.push((t("导入接口"), Glyph::Import, Rc::new(|this, window, cx| this.import_dialog(window, cx))));
        entries.push((t("粘贴 cURL 新建请求"), Glyph::Import, Rc::new(|this, window, cx| this.paste_curl(window, cx))));
        entries.push((t("运行批量测试"), Glyph::Play, Rc::new(|this, _, cx| {
            this.go(Page::Tests, cx);
            if this.runner.task.is_none() {
                this.run_tests(cx);
            }
        })));
        entries.push((t("编辑环境变量"), Glyph::Braces, Rc::new(|this, _, cx| this.go(Page::Envs, cx))));
        entries.push((t("打开设置"), Glyph::Settings2, Rc::new(|this, _, cx| this.go(Page::Settings, cx))));
        entries.push((t("切换界面语言"), Glyph::Languages, Rc::new(|this, window, cx| this.toggle_lang(window, cx))));
        for name in theme::names(cx.theme().is_dark()) {
            entries.push((tf("配色：{}", &[&t(name)]).into(), Glyph::Palette, Rc::new(move |this, _, cx| {
                let dark = cx.theme().is_dark();
                this.set_scheme(name, dark, cx);
            })));
        }
        let state = cx.new(|cx| CommandState::new(window, cx));
        let view = cx.entity();
        let entries = Rc::new(entries);
        let first = Cell::new(true);
        window.open_dialog(cx, move |dialog, window, cx| {
            if first.replace(false) {
                state.update(cx, |s, cx| s.focus(window, cx));
            }
            let (state, entries, words, view) = (state.clone(), entries.clone(), words.clone(), view.clone());
            dialog.close_button(false).p_0().w(px(560.)).margin_top(px(90.)).content(move |content, _, _| {
                let (list, view) = (entries.clone(), view.clone());
                content.child(
                    Command::new(&state)
                        .bordered(false)
                        .placeholder(t("搜接口或命令"))
                        .items(entries.iter().enumerate().map(|(ix, (label, icon, _))| CommandItem::new().label(label.clone()).icon(icon.clone()).keywords(words.get(ix).cloned())))
                        .on_confirm(move |index, window, cx| {
                            window.close_dialog(cx);
                            let Some((_, _, act)) = list.get(index.row).cloned() else { return };
                            view.update(cx, |this, cx| act(this, window, cx));
                        })
                        .max_h(px(380.)),
                )
            })
        });
    }

    // ---- 弹窗 ----

    /// 新建，或修改已有接口的名称、分组和协议。
    pub fn edit_dialog(&mut self, id: Option<usize>, window: &mut Window, cx: &mut Context<Self>) {
        self.store(cx);
        let old = id.and_then(|id| self.ws.get(id)).cloned();
        let folder = old.as_ref().or(self.endpoint()).map(|e| e.folder.clone()).unwrap_or_default();
        let name = cx.new(|cx| InputState::new(window, cx).placeholder(t("例如 订单列表")).default_value(old.as_ref().map(|e| e.name.clone()).unwrap_or_default()));
        let folder = cx.new(|cx| InputState::new(window, cx).placeholder(t("可以留空，用 / 分层")).default_value(folder));
        let protocol = Rc::new(Cell::new(old.as_ref().map(|e| e.protocol).unwrap_or_default()));
        let view = cx.entity();
        let first = Cell::new(true);
        let title = if id.is_some() { t("重命名或移动") } else { t("新建请求") };
        let save: Rc<dyn Fn(&mut Window, &mut App) -> bool> = {
            let (name, folder, protocol) = (name.clone(), folder.clone(), protocol.clone());
            Rc::new(move |window, cx| {
                let text = name.read(cx).value().trim().to_string();
                let text = if text.is_empty() { t("新请求").to_string() } else { text };
                let folder = folder.read(cx).value().split('/').map(str::trim).filter(|p| !p.is_empty()).collect::<Vec<_>>().join("/");
                view.update(cx, |this, cx| {
                    let Some(id) = id else {
                        let endpoint = Endpoint { name: text, folder, protocol: protocol.get(), method: "GET".into(), ..Default::default() };
                        this.add_all(vec![endpoint], window, cx);
                        return;
                    };
                    if let Some(e) = this.ws.get_mut(id) {
                        (e.name, e.folder, e.protocol) = (text, folder, protocol.get());
                    }
                    let saved = this.ws.save(id);
                    this.report(saved, window, cx);
                    this.refresh_tree(cx);
                    if this.current == Some(id) {
                        this.load(window, cx);
                    }
                });
                true
            })
        };
        window.open_dialog(cx, move |dialog, window, cx| {
            if first.replace(false) {
                name.update(cx, |s, cx| s.focus(window, cx));
            }
            let tabs = TabBar::new("protocol").segmented().selected_index(protocol.get() as usize).on_click({
                let protocol = protocol.clone();
                move |ix: &usize, window, _| {
                    protocol.set(Protocol::ALL[*ix]);
                    window.refresh();
                }
            });
            let (ok, enter) = (save.clone(), save.clone());
            dialog
                .title(title.clone())
                .w(px(420.))
                .on_ok(move |_, window, cx| enter(window, cx))
                .child(
                    v_flex()
                        .gap_3()
                        .child(labelled(t("名称"), Input::new(&name).aria_label(t("名称")), cx))
                        .child(labelled(t("分组"), Input::new(&folder).aria_label(t("分组")), cx))
                        .child(labelled(t("协议"), h_flex().child(tabs.children(Protocol::ALL.map(|p| p.label()))), cx)),
                )
                .footer(h_flex().justify_end().gap_2().child(cancel_button()).child(Button::new("dialog-ok").primary().label(t("保存")).on_click(move |_, window, cx| {
                    if ok(window, cx) {
                        window.close_dialog(cx);
                    }
                })))
        });
    }

    pub fn delete_dialog(&mut self, id: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(name) = self.ws.get(id).map(|e| e.name.clone()) else { return };
        let view = cx.entity();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let view = view.clone();
            alert
                .title(tf("删除“{}”？", &[&name]))
                .description(t("对应的文件会一起删除，不能撤销。"))
                .button_props(DialogButtonProps::default().show_cancel(true).ok_text(t("删除")).ok_variant(button::ButtonVariant::Danger).cancel_text(t("取消")))
                .on_ok(move |_, window, cx| {
                    view.update(cx, |this, cx| this.delete(id, window, cx));
                    true
                })
        });
    }

    pub fn import_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = cx.new(|cx| EditorState::new(window, cx).language("json").line_number(false).soft_wrap(true));
        let error: Rc<Cell<Option<String>>> = Rc::default();
        let view = cx.entity();
        let first = Cell::new(true);
        window.open_dialog(cx, move |dialog, window, cx| {
            if first.replace(false) {
                text.update(cx, |s, cx| s.focus(window, cx));
            }
            let message = error.take();
            error.set(message.clone());
            let choose = {
                let text = text.clone();
                move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
                    let paths = cx.prompt_for_paths(PathPromptOptions { files: true, directories: false, multiple: false, prompt: None });
                    let text = text.clone();
                    window
                        .spawn(cx, async move |cx| {
                            let Ok(Ok(Some(paths))) = paths.await else { return };
                            let Some(content) = paths.first().and_then(|p| std::fs::read_to_string(p).ok()) else { return };
                            text.update_in(cx, |s, window, cx| s.set_value(content, window, cx)).ok();
                        })
                        .detach();
                }
            };
            let run = {
                let (text, error, view) = (text.clone(), error.clone(), view.clone());
                move |_: &ClickEvent, window: &mut Window, cx: &mut App| match import::parse(&text.read(cx).value()) {
                    Ok(list) => {
                        window.close_dialog(cx);
                        let count = view.update(cx, |this, cx| this.add_all(list, window, cx));
                        window.push_notification(tf("已导入 {} 个接口", &[&count.to_string()]), cx);
                    }
                    Err(message) => {
                        error.set(Some(tr(&message)));
                        window.refresh();
                    }
                }
            };
            dialog
                .title(t("导入接口"))
                .w(px(600.))
                // 正文里回车是换行，不当作确认
                .on_ok(|_, _, _| false)
                .child(
                    v_flex()
                        .gap_2()
                        .child(div().text_color(cx.theme().muted_foreground).child(t("粘贴 cURL 命令、Postman 集合或 OpenAPI（JSON / YAML），会自动识别。")))
                        .child(div().h(px(240.)).border_1().border_color(cx.theme().border).rounded(cx.theme().radius).overflow_hidden().child(Editor::new(&text).appearance(false).h_full().aria_label(t("要导入的内容"))))
                        .children(message.map(|m| div().text_color(cx.theme().red).child(m))),
                )
                .footer(
                    h_flex()
                        .gap_2()
                        .child(Button::new("import-file").outline().label(t("选择文件")).on_click(choose))
                        .child(div().flex_1())
                        .child(cancel_button())
                        .child(Button::new("import-run").primary().label(t("导入")).on_click(run)),
                )
        });
    }
}

// ---- 共用部件 ----

fn cancel_button() -> Button {
    Button::new("dialog-cancel").outline().label(t("取消")).on_click(|_, window, cx| window.close_dialog(cx))
}

fn labelled(label: SharedString, control: impl IntoElement, cx: &App) -> Div {
    v_flex().gap_1().child(div().text_color(cx.theme().muted_foreground).child(label)).child(control)
}

pub fn page_head(title: SharedString, hint: impl IntoElement, cx: &App) -> Div {
    h_flex().px_6().pt_5().pb_4().gap_3().flex_shrink_0().child(v_flex().flex_1().min_w_0().child(div().text_size(px(20.)).font_weight(FontWeight::SEMIBOLD).child(title)).child(div().text_color(cx.theme().muted_foreground).child(hint)))
}

/// 下拉选择：显示当前项，选中后回调。
pub fn picker(id: impl Into<ElementId>, tip: Option<SharedString>, tint: Option<Hsla>, items: Vec<SharedString>, current: usize, cx: &mut Context<Roundtrip>, pick: impl Fn(&mut Roundtrip, usize, &mut Window, &mut Context<Roundtrip>) + 'static) -> impl IntoElement {
    let view = cx.entity();
    let pick = Rc::new(pick);
    Button::new(id).ghost().small().label(items.get(current).cloned().unwrap_or_default()).dropdown_caret(true).when_some(tip, |b, tip| b.tooltip(tip)).when_some(tint, |b, tint| b.text_color(tint)).dropdown_menu(move |menu, _, _| {
        items.iter().enumerate().fold(menu, |menu, (ix, label)| {
            let (view, pick) = (view.clone(), pick.clone());
            menu.item(PopupMenuItem::new(label.clone()).checked(ix == current).on_click(move |_, window, cx| view.update(cx, |this, cx| pick(this, ix, window, cx))))
        })
    })
}

/// 浮在底面上的面板。
pub fn panel(cx: &App) -> Div {
    let theme = cx.theme();
    div().bg(theme.background).border_1().border_color(theme.border).rounded(theme.radius_lg).shadow_xs().overflow_hidden()
}

pub fn header(cx: &App) -> Div {
    h_flex().h(px(44.)).flex_shrink_0().px_2().gap_2().border_b_1().border_color(cx.theme().border)
}

pub fn empty(title: SharedString, hint: impl Into<SharedString>, cx: &App) -> Div {
    v_flex().size_full().items_center().justify_center().gap_1().px_6().child(div().font_weight(FontWeight::SEMIBOLD).child(title)).child(div().max_w(px(420.)).text_color(cx.theme().muted_foreground).text_center().child(hint.into()))
}

pub fn badge_color(badge: &str, cx: &App) -> Hsla {
    let theme = cx.theme();
    match badge {
        "GET" | "HEAD" | "OPTIONS" => theme.green,
        "DELETE" => theme.red,
        "PATCH" | "GQL" => theme.magenta,
        "WS" | "SSE" => theme.cyan,
        _ => theme.yellow,
    }
}

pub fn badge(badge: &str, cx: &App) -> Div {
    div().text_size(px(11.)).font_weight(FontWeight::SEMIBOLD).font_family(cx.theme().mono_font_family.clone()).text_color(badge_color(badge, cx)).child(badge.to_string())
}

pub fn status_color(status: u16, cx: &App) -> Hsla {
    if status < 400 { cx.theme().green } else { cx.theme().red }
}

pub fn millis(duration: std::time::Duration) -> String {
    let ms = duration.as_secs_f32() * 1000.;
    if ms < 10. { format!("{ms:.1}") } else { format!("{ms:.0}") }
}
