//! 外壳：标题栏、侧边栏、命令面板和弹窗，以及各页共用的小部件。

use crate::{
    app::*,
    hints,
    history::Visit,
    i18n::{t, tf, tr},
    import,
    model::{self, Endpoint, Protocol},
    theme,
    update::Update,
};
use gpui_kit::{
    assets::IconName as Glyph,
    component::{
        button::{Button, ButtonVariants as _},
        command::{Command, CommandItem, CommandState},
        dialog::DialogButtonProps,
        input::{Editor, EditorState, Input, InputState},
        list::ListItem,
        menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenu, PopupMenuItem},
        notification::{Notification, NotificationType},
        tab::{Tab, TabBar},
        tooltip::Tooltip,
        tree::tree,
        *,
    },
    prelude::FluentBuilder as _,
    *,
};
use std::{cell::Cell, collections::HashMap, rc::Rc, time::Duration};

impl Render for Roundtrip {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let (shell, text) = (theme.sidebar, theme.foreground);
        // 字体名用主题解析过的：系统字体在那里已经换成真实的名字
        let font = Font { family: theme.font_family.clone(), ..theme::font(&self.settings.ui, false, true, &self.fonts) };
        let content = match self.page {
            Page::Request if self.current.is_some() => self.request_page(window, cx).into_any_element(),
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
            Page::Cookies => {
                let content = self.cookies_page(cx).into_any_element();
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
            .on_action(cx.listener(|this, _: &FindInResponse, window, cx| this.focus_find(window, cx)))
            .on_action(cx.listener(|this, _: &CopyJsonValue, window, cx| this.copy_json_here(window, cx, |json, path| model::lookup(json, path).map(model::plain))))
            .on_action(cx.listener(|this, _: &CopyJsonKey, window, cx| this.copy_json_here(window, cx, |_, path| path.rsplit_once('.').map(|(_, key)| key.to_string()))))
            .on_action(cx.listener(|this, _: &CopyJsonPath, window, cx| this.copy_json_here(window, cx, |_, path| Some(path.to_string()))))
            .on_action(cx.listener(|this, _: &CopyJsonObject, window, cx| this.copy_json_here(window, cx, |json, path| Self::parent_object(json, path).map(ToString::to_string))))
            .on_action(cx.listener(|this, _: &FilterJsonHere, window, cx| this.filter_json_here(window, cx)))
            .on_action(cx.listener(|this, _: &AssertHere, window, cx| this.assert_here(window, cx)))
            .on_action(cx.listener(|this, _: &ExtractHere, window, cx| this.extract_here(window, cx)))
            .child(self.title_bar(window, cx))
            .child(h_flex().flex_1().min_h_0().items_stretch().when(self.settings.sidebar, |e| e.child(self.side(cx))).child(content))
    }
}

/// 侧边栏里正在拖动的接口，跟着鼠标显示名称。
#[derive(Clone)]
struct Dragged {
    id: usize,
    name: SharedString,
}

impl Render for Dragged {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        div().px_2().py_1().rounded(theme.radius).bg(theme.popover).text_color(theme.popover_foreground).border_1().border_color(theme.border).shadow_md().child(self.name.clone())
    }
}

impl Roundtrip {
    pub fn go(&mut self, page: Page, cx: &mut Context<Self>) {
        self.page = page;
        self.mark_tree(cx);
        cx.notify();
    }

    /// 除请求页以外，内容放在一整块浮起的面板里。
    fn sheet(&self, content: impl IntoElement, cx: &App) -> Div {
        div().flex_1().min_w_0().p_2().pt(px(1.)).when(self.settings.sidebar, |e| e.pl_0()).child(panel(cx).size_full().child(content))
    }

    fn nothing_open(&self, cx: &mut Context<Self>) -> impl IntoElement {
        scene(Some(Route::Idle), t("没有打开的请求"), tf("从左侧选一个、新建，或者按 {} 粘贴 cURL 命令。", &[if cfg!(target_os = "macos") { "⌘V" } else { "Ctrl+V" }]), cx)
            .child(Button::new("empty-new").primary().mt_3().label(t("新建请求")).on_click(cx.listener(|this, _, window, cx| this.edit_dialog(None, window, cx))))
    }

    fn title_bar(&self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let selected = self.open.iter().position(|id| Some(*id) == self.current && self.page == Page::Request);
        let tabs = self.open.iter().filter_map(|&id| {
            let endpoint = self.ws.get(id)?;
            let active = self.current == Some(id) && self.page == Page::Request;
            let (radius, group) = (cx.theme().radius, SharedString::from(format!("open-tab-{id}")));
            // 有的主题里标签底色和标题栏一样，所以自己铺一层，和侧栏的选中项同色
            let fill = active.then(|| div().absolute().inset_0().rounded(radius).bg(theme::selected(cx.theme())));
            let name = full_label(("tab-name", id), endpoint.name.clone()).when(!active, |e| e.text_color(cx.theme().muted_foreground));
            // 鼠标移到标签上才显示，盖在标签右端，平时不占位置
            let ground = if active { theme::selected(cx.theme()) } else { cx.theme().sidebar };
            let close = h_flex().absolute().top_0().bottom_0().right_0().px_1().rounded(radius).bg(ground).invisible().group_hover(group.clone(), |e| e.visible()).child(
                Button::new(("close", id)).ghost().xsmall().icon(IconName::Close).tooltip(shortcut(t("关闭标签"), "W")).accessibility_label(tf("关闭 {}", &[&endpoint.name])).on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.close(id, window, cx);
                })),
            );
            Some(
                Tab::new()
                    .aria_label(endpoint.name.clone())
                    .group(group)
                    .rounded(radius)
                    .children(fill)
                    .child(h_flex().min_w_0().gap_2().child(badge(endpoint.badge(), cx).flex_shrink_0()).child(name))
                    .child(close),
            )
        });
        let safety = self.safety();
        let tint = env_color(safety.color, cx);
        let envs: Vec<SharedString> = self.ws.envs.iter().map(|e| e.name.clone().into()).collect();
        // 标签放不下、会滚出去时，用“第几个 / 总数”提示，点开能看到全部。
        // 放不放得下看上一帧的排版，变了就再画一次
        let crowded = self.tab_scroll.max_offset().x > px(0.);
        let (scroll, view) = (self.tab_scroll.clone(), cx.entity_id());
        window.on_next_frame(move |_, cx| {
            if (scroll.max_offset().x > px(0.)) != crowded {
                cx.notify(view);
            }
        });
        let counter = (crowded && self.open.len() > 1).then(|| {
            let total = self.open.len();
            let label = selected.map_or(total.to_string(), |at| format!("{}/{total}", at + 1));
            let names: Vec<(usize, String)> = self.open.iter().filter_map(|&id| self.ws.get(id).map(|e| (id, format!("{}  {}", e.badge(), e.name)))).collect();
            let (view, keep) = (cx.entity(), self.current);
            Button::new("tab-count").ghost().small().label(label).dropdown_caret(true).tooltip(t("打开的标签")).dropdown_menu(move |menu, _, _| {
                let menu = names.iter().fold(menu.scrollable(true).max_h(px(420.)).max_w(px(460.)), |menu, (id, name)| {
                    let (id, view) = (*id, view.clone());
                    menu.item(PopupMenuItem::new(name.clone()).checked(keep == Some(id)).on_click(move |_, window, cx| view.update(cx, |this, cx| this.select(id, window, cx))))
                });
                let (others, all) = (view.clone(), view.clone());
                menu.separator()
                    .item(PopupMenuItem::new(t("关闭其他标签")).on_click(move |_, window, cx| others.update(cx, |this, cx| this.close_tabs(keep, window, cx))))
                    .item(PopupMenuItem::new(t("关闭全部标签")).on_click(move |_, window, cx| all.update(cx, |this, cx| this.close_tabs(None, window, cx))))
            })
        });
        let target = cx.entity();
        // 不要整条灰底，只让当前标签浮起来
        let bar = TabBar::new("open-requests").segmented().bg(cx.theme().transparent).max_w_full().max_width(px(240.)).track_scroll(&self.tab_scroll).on_click(cx.listener(|this, at: &usize, window, cx| {
            if let Some(&id) = this.open.get(*at) {
                this.select(id, window, cx);
            }
        }))
        .context_menu(move |at, menu, _, cx| {
            let Some(id) = target.read(cx).open.get(at).copied() else { return menu };
            let (others, all) = (target.clone(), target.clone());
            menu.item(PopupMenuItem::new(t("关闭其他标签")).on_click(move |_, window, cx| others.update(cx, |this, cx| this.close_tabs(Some(id), window, cx))))
                .item(PopupMenuItem::new(t("关闭全部标签")).on_click(move |_, window, cx| all.update(cx, |this, cx| this.close_tabs(None, window, cx))))
        });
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
                .children(counter.map(|counter| div().flex_shrink_0().child(counter)))
                .child(hold(Button::new("palette").ghost().small().icon(Glyph::Search).tooltip(shortcut(t("搜索和命令"), "K")).on_click(cx.listener(|this, _, window, cx| this.open_palette(window, cx)))))
                .when(safety.mode != 0, |e| e.child(div().text_color(cx.theme().red).child(if safety.mode == 2 { t("只读") } else { t("写入需确认") })))
                .child(picker("env", Some((Glyph::Braces, t("当前环境"))), tint, envs, self.env_index(), cx, |this, ix, window, cx| this.set_env(ix, window, cx))),
        )
    }

    fn side(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let nav = |id: &'static str, page: Page, icon: Glyph, label: SharedString, cx: &mut Context<Self>| {
            let active = self.page == page;
            let accent = theme::accent(cx.theme());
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
                // 灰底留给当前接口和标签，这里只用图标颜色和粗体
                .when(active, |e| e.font_weight(FontWeight::SEMIBOLD))
                .child(Icon::new(icon).size_4().text_color(if active { accent } else { cx.theme().muted_foreground }))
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
            .child(nav("nav-cookies", Page::Cookies, Glyph::Cookie, "Cookie".into(), cx))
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
                    .child(tool("new", Glyph::Plus, shortcut(t("新建请求"), "N")).on_click(cx.listener(|this, _, window, cx| this.edit_dialog(None, window, cx)))),
            )
            .child(div().flex_1().min_h_0().child(if self.show_history { self.history_list(cx).into_any_element() } else { self.tree(cx).into_any_element() }))
            .child(v_flex().mt_2().pt_2().border_t_1().border_color(cx.theme().border).children(self.update_row(cx)).child(self.project_switch(cx)).child(nav("nav-settings", Page::Settings, Glyph::Settings2, t("设置"), cx)))
    }

    /// 有新版本时才出现，点一下就下载；下载好了再点一下就重启安装。
    fn update_row(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        type Act = fn(&mut Roundtrip, &mut Window, &mut Context<Roundtrip>);
        let (label, act): (SharedString, Act) = match &self.update {
            Update::Found(release) => (tf("有新版本 {}", &[&release.version]).into(), Self::get_update),
            Update::Downloading(release, stop) => (tf("正在下载 {}", &[&release.progress(stop)]).into(), Self::show_update),
            Update::Ready(..) => (t("重启并安装"), Self::install_update),
            Update::Installing => (t("正在安装"), Self::show_update),
            Update::Stuck(..) => (t("更新失败，点击查看"), Self::show_update),
            _ => return None,
        };
        let accent = theme::accent(cx.theme());
        let row = h_flex().id("nav-update").role(Role::Button).aria_label(label.clone()).h(px(30.)).px_2().gap_2().rounded(cx.theme().radius).cursor_pointer().hover(|e| e.bg(cx.theme().accent));
        Some(row.text_color(accent).child(Icon::new(Glyph::Download).size_4()).child(label).on_click(cx.listener(move |this, _, window, cx| act(this, window, cx))))
    }

    fn history_list(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let small = px(self.settings.ui.size - 1.);
        // 同一个接口往往有很多条，只比对一次；接口已经不在了的不显示
        let mut found = HashMap::new();
        let visits: Vec<usize> = self.history.visits.iter().enumerate().filter(|(_, v)| v.id != 0 && *found.entry(v.id).or_insert_with(|| self.found(v.id, cx))).map(|(ix, _)| ix).collect();
        let hint = if self.history.visits.is_empty() {
            Some(t("发送过的请求会出现在这里。"))
        } else if visits.is_empty() {
            Some(t("没有匹配的请求。"))
        } else {
            None
        };
        let count = visits.len();
        let head = h_flex()
            .h(px(28.))
            .pl_2()
            .flex_shrink_0()
            .text_size(small)
            .text_color(muted)
            .child(div().flex_1().child(tf("{} 条", &[&count.to_string()])))
            .child(Button::new("clear-history").ghost().xsmall().label(t("清空")).on_click(cx.listener(|this, _, window, cx| this.clear_history_dialog(window, cx))));
        let list = uniform_list("history-list", count, cx.processor(move |this, range: std::ops::Range<usize>, _, cx| visits[range].iter().filter_map(|ix| Some(this.visit_row(this.history.visits.get(*ix)?, cx))).collect::<Vec<_>>()));
        v_flex().size_full().when(!self.history.visits.is_empty(), |e| e.child(head)).children(hint.map(|hint| div().p_2().text_color(muted).child(hint))).child(list.flex_1().min_h_0())
    }

    fn visit_row(&self, visit: &Visit, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let small = px(self.settings.ui.size - 1.);
        let (id, key, view) = (visit.id, visit.key, cx.entity());
        let active = self.past.as_ref().is_some_and(|past| past.visit.key == key) && self.page == Page::Request;
        let (label, color) = match visit.status {
            Some(status) => (status.to_string().into(), status_color(status, cx)),
            None => (t("失败"), cx.theme().red),
        };
        h_flex()
            .id(("visit", key))
            .w_full()
            .h(px(28.))
            .px_2()
            .gap_2()
            .rounded(cx.theme().radius)
            .cursor_pointer()
            .when(!active, |e| e.hover(|e| e.bg(cx.theme().accent)))
            .when(active, |e| e.bg(theme::selected(cx.theme())))
            .child(div().min_w(px(32.)).flex_shrink_0().text_size(small).text_color(color).child(label))
            .child(full_label(("visit-name", key), visit.name.clone()).flex_1())
            .child(div().flex_shrink_0().text_size(small).text_color(cx.theme().muted_foreground).child(visit.when(true)))
            .on_click(cx.listener(move |this, _, window, cx| this.open_visit(key, window, cx)))
            .context_menu(move |menu, _, cx| Self::side_menu(&view, id, menu, cx))
    }

    fn clear_history_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let view = cx.entity();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let view = view.clone();
            alert
                .title(t("清空历史记录？"))
                .description(t("当前项目留着的请求和响应都会删除，不能撤销。"))
                .button_props(DialogButtonProps::default().show_cancel(true).ok_text(t("清空")).ok_variant(button::ButtonVariant::Danger).cancel_text(t("取消")))
                .on_ok(move |_, window, cx| {
                    view.update(cx, |this, cx| this.clear_history(window, cx));
                    true
                })
        });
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
                let (target, folder) = (view.clone(), item.id.trim_start_matches('/').to_string());
                let settings = (!folder.is_empty()).then(|| {
                    let target = target.clone();
                    let folder = folder.clone();
                    div().invisible().group_hover("folder-row", |e| e.visible()).child(
                        Button::new(("folder-settings", ix)).ghost().xsmall().icon(Glyph::Settings2)
                            .tooltip(t("分组设置")).on_click(move |_, window, cx| {
                                cx.stop_propagation();
                                target.update(cx, |this, cx| this.settings_dialog(folder.clone(), window, cx));
                            })
                    )
                });
                // 分组只负责展开收起，选中行仍然留给当前接口
                let keep = move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
                    let view = view.clone();
                    cx.defer(move |cx| view.update(cx, |this, cx| this.mark_tree(cx)));
                };
                let row = row.drag_over::<Dragged>(|style, _, _, cx| style.bg(cx.theme().drop_target)).on_drop(move |dragged: &Dragged, window, cx| target.update(cx, |this, cx| this.move_to(dragged.id, &folder, None, window, cx)));
                let arrow = if entry.is_expanded() { IconName::ChevronDown } else { IconName::ChevronRight };
                return row.text_size(px(size - 1.)).on_click(keep).child(
                    h_flex().group("folder-row")
                        .gap_1()
                        .text_color(cx.theme().muted_foreground)
                        .child(Icon::new(arrow).size_3())
                        .child(div().flex_1().min_w_0().truncate().child(item.label.clone()))
                        .children(settings)
                        .child(item.children.len().to_string()),
                );
            };
            let active = this.current == Some(id) && this.page == Page::Request;
            let label = badge(endpoint.badge(), cx);
            let (view, target, folder) = (view.clone(), view.clone(), endpoint.folder.clone());
            row.pl_4()
                .text_size(px(size))
                .on_drag(Dragged { id, name: endpoint.name.clone().into() }, |dragged, _, _, cx| cx.new(|_| dragged.clone()))
                // 放在一个接口的上半行就插到它前面，下半行插到它后面
                .suffix(move |_, _| {
                    let half = |after: bool| {
                        let (target, folder) = (target.clone(), folder.clone());
                        div()
                            .absolute()
                            .left_0()
                            .right_0()
                            .h_1_2()
                            .map(|e| if after { e.bottom_0() } else { e.top_0() })
                            .drag_over::<Dragged>(move |style, _, _, cx| {
                                let style = style.border_color(cx.theme().drag_border);
                                if after { style.border_b_2() } else { style.border_t_2() }
                            })
                            .on_drop(move |dragged: &Dragged, window, cx| target.update(cx, |this, cx| this.move_to(dragged.id, &folder, Some((id, after)), window, cx)))
                    };
                    div().absolute().inset_0().child(half(false)).child(half(true))
                })
                .when(active, |item| item.bg(cx.theme().list_active))
                .child(h_flex().gap_2().child(div().w(px(50.)).flex_shrink_0().child(label)).child(full_label(("request-name", id), endpoint.name.clone()).flex_1()))
                .on_click(move |_, window, cx| view.update(cx, |this, cx| this.select(id, window, cx)))
        })
        .context_menu(move |_, entry, menu, _, cx| match (entry.item().id.strip_prefix('/'), entry.item().id.parse()) {
            (Some(folder), _) => Self::group_menu(&target, folder, menu),
            (_, Ok(id)) => Self::side_menu(&target, id, menu, cx),
            _ => menu,
        })
        .into_any_element()
    }

    /// 右键一个分组的菜单。
    fn group_menu(view: &Entity<Self>, folder: &str, menu: PopupMenu) -> PopupMenu {
        type Act = fn(&mut Roundtrip, String, &mut Window, &mut Context<Roundtrip>);
        let item = |label: &'static str, act: Act| {
            let (view, folder) = (view.clone(), folder.to_string());
            PopupMenuItem::new(t(label)).on_click(move |_, window, cx| view.update(cx, |this, cx| act(this, folder.clone(), window, cx)))
        };
        let run = item("运行这个分组的测试", |this, folder, window, cx| {
            if this.runner.task.is_none() {
                this.runner.scope = Some(folder);
                this.go(Page::Tests, cx);
                this.run_tests(false, window, cx);
            }
        });
        // 未分类的不是真正的分组，没有公共设置
        let menu = if folder.is_empty() { menu } else { menu.item(item("分组设置", |this, folder, window, cx| this.settings_dialog(folder, window, cx))) };
        // 上级分组可能没有直接放请求，侧边栏里看不到，从这里进
        let parents = folder.match_indices('/').map(|(at, _)| folder[..at].to_string());
        let menu = parents.fold(menu, |menu, parent| {
            let (view, label) = (view.clone(), tf("上级分组“{}”的设置", &[&parent]));
            menu.item(PopupMenuItem::new(label).on_click(move |_, window, cx| view.update(cx, |this, cx| this.settings_dialog(parent.clone(), window, cx))))
        });
        menu.item(run).item(item("重命名分组", |this, folder, window, cx| this.group_dialog(folder, window, cx)))
            .separator()
            .item(item("删除分组", |this, folder, window, cx| this.delete_group_dialog(folder, window, cx)).danger())
    }

    // ---- 命令面板 ----

    pub fn open_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        type Act = Rc<dyn Fn(&mut Roundtrip, &mut Window, &mut Context<Roundtrip>)>;
        let mut entries: Vec<(SharedString, Glyph, Act)> = vec![];
        // 接口排在最前面，和 entries 的开头一一对应
        let vars = self.vars();
        let words: Rc<Vec<SharedString>> = Rc::new(self.ws.endpoints.iter().map(|e| Self::search_text(&self.ws.resolve(&e.endpoint), &vars).into()).collect());
        for saved in &self.ws.endpoints {
            let id = saved.id;
            entries.push((format!("{}  {}", saved.endpoint.badge(), saved.endpoint.name).into(), Glyph::ArrowRightLeft, Rc::new(move |this, window, cx| this.select(id, window, cx))));
        }
        entries.push((t("新建请求"), Glyph::Plus, Rc::new(|this, window, cx| this.edit_dialog(None, window, cx))));
        entries.push((t("导入接口"), Glyph::Import, Rc::new(|this, window, cx| this.import_dialog(window, cx))));
        entries.push((t("粘贴 cURL 新建请求"), Glyph::Import, Rc::new(|this, window, cx| this.paste_curl(window, cx))));
        entries.push((t("运行批量测试"), Glyph::Play, Rc::new(|this, window, cx| {
            this.go(Page::Tests, cx);
            if this.runner.task.is_none() {
                this.runner.scope = None;
                this.run_tests(false, window, cx);
            }
        })));
        entries.push((t("编辑环境变量"), Glyph::Braces, Rc::new(|this, _, cx| this.go(Page::Envs, cx))));
        entries.push((t("查看 Cookie"), Glyph::Cookie, Rc::new(|this, _, cx| this.go(Page::Cookies, cx))));
        for project in self.settings.projects.iter().filter(|p| p.path != self.settings.workspace) {
            let path = project.path.clone();
            entries.push((tf("切换到项目：{}", &[&project.name]).into(), Glyph::Folder, Rc::new(move |this, window, cx| this.switch_project(path.clone(), window, cx))));
        }
        entries.push((t("新建项目"), Glyph::Folder, Rc::new(|this, window, cx| this.project_dialog(None, window, cx))));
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
                let folder = clean_folder(&folder.read(cx).value());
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
            let tabs = segments("protocol", protocol.get() as usize, Protocol::ALL.map(|p| p.label()), cx).on_click({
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
                        .child(labelled(t("协议"), h_flex().child(tabs), cx)),
                )
                .footer(h_flex().justify_end().gap_2().child(cancel_button()).child(Button::new("dialog-ok").primary().label(t("保存")).on_click(move |_, window, cx| {
                    if ok(window, cx) {
                        window.close_dialog(cx);
                    }
                })))
        });
    }

    pub fn guard_send(&mut self, dangerous: bool, label: String,
        send: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
        window: &mut Window, cx: &mut Context<Self>) {
        let policy = self.safety();
        if !dangerous || policy.mode == 0 {
            return send(self, window, cx);
        }
        if policy.mode == 2 {
            return window.push_notification(toast(NotificationType::Warning, t("只读环境仅允许 GET、HEAD 和 OPTIONS 请求")), cx);
        }
        let view = cx.entity();
        let name = self.env_name();
        let root = self.ws.root.clone();
        let send = Rc::new(send);
        window.open_alert_dialog(cx, move |alert, _, _| {
            let (view, name, root, send) = (view.clone(), name.clone(), root.clone(), send.clone());
            alert.title(tf("确认向环境“{}”发送？", &[&name]))
                .description(tf("{} 可能写入数据或触发自动登录。", &[&label]))
                .button_props(DialogButtonProps::default().show_cancel(true).ok_text(t("发送")).ok_variant(button::ButtonVariant::Danger).cancel_text(t("取消")))
                .on_ok(move |_, window, cx| {
                    view.update(cx, |this, cx| {
                        if this.ws.root == root && this.env_name() == name && this.safety() == policy {
                            send(this, window, cx);
                        }
                    });
                    true
                })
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

    /// 分组的公共设置：基础地址、请求头和鉴权。
    pub fn settings_dialog(&mut self, folder: String, window: &mut Window, cx: &mut Context<Self>) {
        self.flush(cx);
        self.load_group(&folder, window, cx);
        let view = cx.entity();
        window.open_dialog(cx, move |dialog, _, cx| {
            let form = view.update(cx, |this, cx| div().id("group-content").max_h(px(480.)).overflow_y_scroll().child(this.settings_form(cx)).into_any_element());
            let save = view.clone();
            dialog.title(tf("“{}”的分组设置", &[&folder])).w(px(660.)).on_ok(|_, _, _| false).child(form).footer(h_flex().justify_end().gap_2().child(cancel_button()).child(Button::new("dialog-ok").primary().label(t("保存")).on_click(move |_, window, cx| {
                if save.update(cx, |this, cx| this.save_group(window, cx)) {
                    window.close_dialog(cx);
                }
            })))
        });
    }

    fn settings_form(&self, cx: &mut Context<Self>) -> Div {
        let muted = cx.theme().muted_foreground;
        let vars = Rc::new(self.vars());
        let border = cx.theme().border;
        let base = labelled(t("基础地址"), hints::marked(Input::new(&self.group_form.base), &vars).aria_label(t("基础地址")), cx).child(div().text_color(muted).child(t("请求的地址以 / 开头时，接在这个地址后面。")));
        let headers = labelled(t("公共请求头"), div().h(px(190.)).border_1().border_color(border).rounded(cx.theme().radius).overflow_hidden().child(self.table(Rows::Group, cx)), cx);
        let auth = labelled(t("鉴权"), self.auth_form(Whose::Group, cx), cx);
        v_flex()
            .gap_4()
            .child(div().text_color(muted).child(t("这个分组和下级分组里的请求都会用到。请求自己写了同名的请求头或鉴权，就用自己的；不想带某个请求头，在请求里加上同名的一行再取消勾选。")))
            .child(base)
            .child(headers)
            .child(auth)
            .child(self.script_editors(true, cx))
    }

    fn group_dialog(&mut self, folder: String, window: &mut Window, cx: &mut Context<Self>) {
        let name = cx.new(|cx| InputState::new(window, cx).placeholder(t("用 / 分层，和已有分组同名会合并")).default_value(folder.clone()));
        let view = cx.entity();
        let first = Cell::new(true);
        window.open_alert_dialog(cx, move |alert, window, cx| {
            if first.replace(false) {
                name.update(cx, |s, cx| s.focus(window, cx));
            }
            let (input, view, folder) = (name.clone(), view.clone(), folder.clone());
            alert
                .title(t("重命名分组"))
                .description(Input::new(&name).aria_label(t("名称")))
                .button_props(DialogButtonProps::default().show_cancel(true).ok_text(t("保存")).cancel_text(t("取消")))
                .on_ok(move |_, window, cx| {
                    let name = clean_folder(&input.read(cx).value());
                    if name.is_empty() {
                        window.push_notification(toast(NotificationType::Warning, t("名称不能为空")), cx);
                        return false;
                    }
                    view.update(cx, |this, cx| this.rename_group(&folder, &name, window, cx));
                    true
                })
        });
    }

    fn delete_group_dialog(&mut self, folder: String, window: &mut Window, cx: &mut Context<Self>) {
        let count = self.group(&folder).len().to_string();
        let label = if folder.is_empty() { t("未分类") } else { folder.clone().into() };
        let view = cx.entity();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let (view, folder) = (view.clone(), folder.clone());
            alert
                .title(tf("删除分组“{}”？", &[&label]))
                .description(tf("里面的 {} 个请求和对应的文件会一起删除，不能撤销。", &[&count]))
                .button_props(DialogButtonProps::default().show_cancel(true).ok_text(t("删除")).ok_variant(button::ButtonVariant::Danger).cancel_text(t("取消")))
                .on_ok(move |_, window, cx| {
                    view.update(cx, |this, cx| this.delete_group(&folder, window, cx));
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
                        view.update(cx, |this, cx| this.import_all(list, window, cx));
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
                        .child(div().text_color(cx.theme().muted_foreground).child(t("粘贴 cURL 命令、OpenAPI、HAR，或者 Postman、Insomnia、Bruno 导出的内容，会自动识别。")))
                        .child(div().h(px(240.)).border_1().border_color(cx.theme().border).rounded(cx.theme().radius).overflow_hidden().child(Editor::new(&text).appearance(false).h_full().aria_label(t("要导入的内容"))))
                        .children(message.map(|m| div().px_3().py_2().rounded(cx.theme().radius).bg(cx.theme().red.opacity(0.1)).text_color(cx.theme().red).child(m))),
                )
                .footer(
                    h_flex()
                        .gap_2()
                        .child(Button::new("import-file").outline().label(t("选择文件")).on_click(choose))
                        .child(div().flex_1())
                        .child(cancel_button())
                        .child(Button::new("import-run").primary().icon(Glyph::Import).label(t("导入")).on_click(run)),
                )
        });
    }
}

// ---- 共用部件 ----

fn cancel_button() -> Button {
    Button::new("dialog-cancel").outline().label(t("取消")).on_click(|_, window, cx| window.close_dialog(cx))
}

/// 分组名去掉多余的空格和 `/`。
fn clean_folder(text: &str) -> String {
    text.split('/').map(str::trim).filter(|p| !p.is_empty()).collect::<Vec<_>>().join("/")
}

fn labelled(label: SharedString, control: impl IntoElement, cx: &App) -> Div {
    v_flex().gap_1().child(div().text_color(cx.theme().muted_foreground).child(label)).child(control)
}

pub fn page_head(title: SharedString, hint: impl IntoElement, cx: &App) -> Div {
    h_flex().px_6().pt_5().pb_4().gap_3().flex_shrink_0().child(v_flex().flex_1().min_w_0().child(div().text_size(px(20.)).font_weight(FontWeight::SEMIBOLD).child(title)).child(div().text_color(cx.theme().muted_foreground).child(hint)))
}

/// 下拉选择：显示当前项，选中后回调；`tip` 是图标和悬停提示。
pub fn picker(id: impl Into<ElementId>, tip: Option<(Glyph, SharedString)>, tint: Option<Hsla>, items: Vec<SharedString>, current: usize, cx: &mut Context<Roundtrip>, pick: impl Fn(&mut Roundtrip, usize, &mut Window, &mut Context<Roundtrip>) + 'static) -> impl IntoElement {
    let view = cx.entity();
    let pick = Rc::new(pick);
    Button::new(id).ghost().small().label(items.get(current).cloned().unwrap_or_default()).dropdown_caret(true).when_some(tip, |b, (icon, tip)| b.icon(icon).tooltip(tip)).when_some(tint, |b, tint| b.text_color(tint)).dropdown_menu(move |menu, _, _| {
        let menu = if items.len() > 10 { menu.scrollable(true).max_h(px(320.)) } else { menu };
        items.iter().enumerate().fold(menu, |menu, (ix, label)| {
            let (view, pick) = (view.clone(), pick.clone());
            menu.item(PopupMenuItem::new(label.clone()).checked(ix == current).on_click(move |_, window, cx| view.update(cx, |this, cx| pick(this, ix, window, cx))))
        })
    })
}

/// 几选一的分段按钮。
pub fn segments(id: impl Into<ElementId>, selected: usize, labels: impl IntoIterator<Item = impl Into<SharedString>>, cx: &App) -> TabBar {
    let theme = cx.theme();
    let bar = TabBar::new(id).segmented();
    let labels = labels.into_iter().map(Into::into);
    if !theme.is_dark() {
        return bar.selected_index(selected).children(labels.collect::<Vec<SharedString>>());
    }
    // 组件把选中项涂成窗口底色，深色主题里比周围还暗，看着像凹下去，所以自己铺一层亮的
    let (fill, radius) = (theme.tab_bar_segmented.blend(theme.foreground.opacity(0.18)), theme.radius - px(2.));
    bar.children(labels.enumerate().map(|(ix, label)| {
        let active = ix == selected;
        Tab::new().aria_label(label.clone()).rounded(radius).selected(active).when(active, |tab| tab.child(div().absolute().inset_0().rounded(radius).bg(fill))).child(div().relative().child(label))
    }))
}

/// 浮在底面上的面板。
pub fn panel(cx: &App) -> Div {
    let theme = cx.theme();
    div().bg(theme.background).border_1().border_color(theme.border).rounded(theme.radius_lg).shadow_sm().overflow_hidden()
}

pub fn header(cx: &App) -> Div {
    h_flex().h(px(44.)).flex_shrink_0().px_2().gap_2().border_b_1().border_color(cx.theme().border)
}

pub fn empty(title: SharedString, hint: impl Into<SharedString>, cx: &App) -> Div {
    scene(None, title, hint, cx)
}

#[derive(Clone, Copy)]
pub enum Route {
    Idle,
    Moving,
    Broken,
}

/// 一去一回的小图：左边是本机，右边是服务端。
fn route(state: Route, cx: &App) -> Div {
    let theme = cx.theme();
    let accent = theme::accent(theme);
    let far = if matches!(state, Route::Broken) { theme.red } else { accent };
    let end = |color: Hsla| div().absolute().top_0().size(px(14.)).rounded_full().border_2().border_color(color).bg(color.opacity(0.15));
    let track = |left: f32, width: f32, color: Hsla| div().absolute().top(px(6.)).left(px(left)).w(px(width)).h(px(2.)).rounded_full().bg(color.opacity(0.3));
    let base = div().relative().w(px(140.)).h(px(14.)).mb_3().child(end(accent).left_0()).child(end(far).right_0());
    match state {
        Route::Idle => base.child(track(20., 100., accent)),
        Route::Broken => base.child(track(20., 38., accent)).child(track(82., 38., far)),
        Route::Moving => base.child(track(20., 100., accent)).child(
            div().absolute().top(px(3.)).size(px(8.)).rounded_full().bg(accent).with_animation("route", Animation::new(Duration::from_millis(1800)).repeat(), |dot, t| {
                dot.left(px(20. + 92. * ease_in_out(if t < 0.5 { t * 2. } else { 2. - t * 2. })))
            }),
        ),
    }
}

/// 空白页：可以带一张往返的小图。
pub fn scene(state: Option<Route>, title: SharedString, hint: impl Into<SharedString>, cx: &App) -> Div {
    v_flex().size_full().items_center().justify_center().gap_1().px_6().children(state.map(|state| route(state, cx))).child(div().text_size(px(15.)).font_weight(FontWeight::SEMIBOLD).child(title)).child(div().max_w(px(420.)).text_color(cx.theme().muted_foreground).text_center().child(hint.into()))
}

pub fn env_color(color: usize, cx: &App) -> Option<Hsla> {
    match color {
        1 => Some(cx.theme().green),
        2 => Some(rgb(0x438bea).into()),
        3 => Some(rgb(0xef9135).into()),
        4 => Some(cx.theme().red),
        _ => None,
    }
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

/// 标记上的文字颜色，保证在标记的浅底上看得清。
pub fn badge_text(badge: &str, cx: &App) -> Hsla {
    let theme = cx.theme();
    let tone = badge_color(badge, cx);
    theme::legible(tone, theme::selected(theme).blend(tone.opacity(0.12)), theme.is_dark())
}

pub fn badge(badge: &str, cx: &App) -> Div {
    let tone = badge_color(badge, cx);
    div().px(px(5.)).rounded(px(5.)).bg(tone.opacity(0.12)).text_center().text_size(px(10.)).font_weight(FontWeight::SEMIBOLD).font_family(cx.theme().mono_font_family.clone()).text_color(badge_text(badge, cx)).child(badge.to_string())
}

pub fn full_label(id: impl Into<ElementId>, text: String) -> Stateful<Div> {
    div().id(id).min_w_0().truncate().child(text.clone())
        .tooltip(move |window, cx| Tooltip::new(text.clone()).max_w(px(520.)).build(window, cx))
}

pub fn shortcut(label: SharedString, key: &str) -> SharedString {
    let prefix = if cfg!(target_os = "macos") { "⌘" } else { "Ctrl+" };
    format!("{label}  {prefix}{key}").into()
}

/// 发送的快捷键，给提示文字用。
pub fn send_keys() -> &'static str {
    if cfg!(target_os = "macos") { "⌘↩" } else { "Ctrl+Enter" }
}

/// 右下角的提示。
pub fn toast(kind: NotificationType, title: impl Into<SharedString>) -> Notification {
    toast_with(kind, title, None)
}

/// 带第二行说明的提示。
pub fn toast_with(kind: NotificationType, title: impl Into<SharedString>, detail: Option<SharedString>) -> Notification {
    let title = title.into();
    Notification::new().content(move |_, _, cx| {
        let theme = cx.theme();
        let (icon, tone) = match kind {
            NotificationType::Info => (IconName::Info, theme::accent(theme)),
            NotificationType::Success => (IconName::CircleCheck, theme.green),
            NotificationType::Warning => (IconName::TriangleAlert, theme.yellow),
            NotificationType::Error => (IconName::CircleX, theme.red),
        };
        let mark = h_flex().size(px(32.)).flex_shrink_0().justify_center().rounded_full().bg(tone.opacity(0.14)).child(Icon::new(icon).size_4().text_color(tone));
        let detail = detail.clone().map(|detail| div().text_color(theme.muted_foreground).child(detail));
        h_flex().text_sm().gap_3().child(mark).child(v_flex().flex_1().min_w_0().gap(px(2.)).child(div().font_weight(FontWeight::SEMIBOLD).child(title.clone())).children(detail)).into_any_element()
    })
}

pub fn status_color(status: u16, cx: &App) -> Hsla {
    match status / 100 {
        2 => cx.theme().green,
        3 => cx.theme().blue,
        4 => rgb(0xe58a30).into(),
        5 => cx.theme().red,
        _ => cx.theme().muted_foreground,
    }
}

pub fn elapsed(duration: std::time::Duration) -> String {
    let ms = duration.as_secs_f32() * 1000.;
    if ms < 10. {
        format!("{ms:.1} ms")
    } else if ms < 999.5 {
        format!("{ms:.0} ms")
    } else {
        format!("{:.2} s", ms / 1000.)
    }
}
