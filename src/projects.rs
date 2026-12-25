//! 项目：每个项目是一个集合文件夹，在侧边栏底部切换。

use crate::{app::*, i18n::{t, tf}, shell::toast, store::Project};
use gpui_kit::{
    assets::IconName as Glyph,
    component::{
        button::{Button, ButtonVariants as _},
        dialog::DialogButtonProps,
        input::{Input, InputState},
        menu::{DropdownMenu as _, PopupMenuItem},
        *,
    },
    *,
};
use std::{cell::Cell, path::PathBuf};

impl Roundtrip {
    /// 换到另一个项目，留在当前页面。
    pub fn switch_project(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        if path == self.settings.workspace {
            return;
        }
        self.flush(cx);
        self.settings.switch(&path);
        self.filter.update(cx, |s, cx| s.set_value("", window, cx));
        let page = self.page;
        self.enter_workspace(window, cx);
        self.go(page, cx);
        self.touch(cx);
    }

    /// 选一个文件夹当作项目打开。
    pub fn add_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions { files: false, directories: true, multiple: false, prompt: None });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = paths.await else { return };
            let Some(path) = paths.into_iter().next() else { return };
            this.update_in(cx, |this, window, cx| this.switch_project(path, window, cx)).ok();
        })
        .detach();
    }

    /// 侧边栏底部的项目切换。
    pub fn project_switch(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let current = self.settings.project_index();
        let projects: Vec<(String, PathBuf)> = self.settings.projects.iter().map(|p| (p.name.clone(), p.path.clone())).collect();
        let name = projects.get(current).map(|(name, _)| name.clone()).unwrap_or_default();
        let view = cx.entity();
        Button::new("project")
            .ghost()
            .w(px(212.))
            .h(px(30.))
            .px_2()
            .accessibility_label(tf("当前项目：{}", &[&name]))
            .tooltip(t("切换项目"))
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_2()
                    .child(Icon::new(Glyph::Folder).size_4().text_color(muted))
                    .child(div().flex_1().min_w_0().truncate().child(name))
                    .child(Icon::new(Glyph::ChevronsUpDown).size_3().text_color(muted)),
            )
            .dropdown_menu_with_anchor(Anchor::BottomLeft, move |menu, _, _| {
                type Act = fn(&mut Roundtrip, usize, &mut Window, &mut Context<Roundtrip>);
                let item = |label: &'static str, act: Act| {
                    let view = view.clone();
                    PopupMenuItem::new(t(label)).on_click(move |_, window, cx| view.update(cx, |this, cx| act(this, current, window, cx)))
                };
                let menu = projects.iter().enumerate().fold(menu.min_w(px(212.)).max_w(px(360.)), |menu, (ix, (name, path))| {
                    let (view, path) = (view.clone(), path.clone());
                    menu.item(PopupMenuItem::new(name.clone()).checked(ix == current).on_click(move |_, window, cx| view.update(cx, |this, cx| this.switch_project(path.clone(), window, cx))))
                });
                let menu = menu
                    .separator()
                    .item(item("新建项目", |this, _, window, cx| this.project_dialog(None, window, cx)))
                    .item(item("添加文件夹为项目", |this, _, window, cx| this.add_folder(window, cx)))
                    .separator()
                    .item(item("重命名项目", |this, ix, window, cx| this.project_dialog(Some(ix), window, cx)));
                // 至少留一个
                if projects.len() > 1 { menu.item(item("移除项目", |this, ix, window, cx| this.drop_project(ix, window, cx)).danger()) } else { menu }
            })
    }

    /// 新建项目，或给已有的改名。
    pub fn project_dialog(&mut self, ix: Option<usize>, window: &mut Window, cx: &mut Context<Self>) {
        let old = ix.and_then(|ix| self.settings.projects.get(ix)).map(|p| p.name.clone()).unwrap_or_default();
        let name = cx.new(|cx| InputState::new(window, cx).placeholder(t("例如 商城")).default_value(old));
        let view = cx.entity();
        let first = Cell::new(true);
        window.open_alert_dialog(cx, move |alert, window, cx| {
            if first.replace(false) {
                name.update(cx, |s, cx| s.focus(window, cx));
            }
            let (input, view) = (name.clone(), view.clone());
            alert
                .title(if ix.is_some() { t("重命名项目") } else { t("新建项目") })
                .description(Input::new(&name).aria_label(t("名称")))
                .button_props(DialogButtonProps::default().show_cancel(true).ok_text(t("保存")).cancel_text(t("取消")))
                .on_ok(move |_, window, cx| {
                    let name = input.read(cx).value().trim().to_string();
                    view.update(cx, |this, cx| this.save_project(ix, name, window, cx))
                })
        });
    }

    /// 返回 true 才关掉弹窗。
    fn save_project(&mut self, ix: Option<usize>, name: String, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let taken = self.settings.projects.iter().enumerate().any(|(i, p)| p.name == name && Some(i) != ix);
        if name.is_empty() || taken {
            window.push_notification(toast(notification::NotificationType::Warning, if taken { t("已经有同名的项目") } else { t("名称不能为空") }), cx);
            return false;
        }
        match ix {
            // 只改显示的名称。钥匙串按文件夹路径存密钥，所以不动文件夹
            Some(ix) => {
                if let Some(project) = self.settings.projects.get_mut(ix) {
                    project.name = name;
                }
                self.touch(cx);
            }
            None => {
                let path = self.settings.new_project_path(&name);
                self.settings.projects.push(Project { name, path: path.clone(), ..Default::default() });
                self.switch_project(path, window, cx);
                self.go(Page::Request, cx);
            }
        }
        true
    }

    /// 只从列表里去掉，文件都留着。
    fn drop_project(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Project { name, path, .. }) = self.settings.projects.get(ix).cloned() else { return };
        let view = cx.entity();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let (view, path) = (view.clone(), path.clone());
            alert
                .title(tf("移除项目“{}”？", &[&name]))
                .description(tf("只从列表里移除，文件都会保留在 {}。", &[&path.display().to_string()]))
                .button_props(DialogButtonProps::default().show_cancel(true).ok_text(t("移除")).ok_variant(button::ButtonVariant::Danger).cancel_text(t("取消")))
                .on_ok(move |_, window, cx| {
                    view.update(cx, |this, cx| {
                        let Some(next) = this.settings.projects.iter().find(|p| p.path != path).map(|p| p.path.clone()) else { return };
                        if this.settings.workspace == path {
                            this.switch_project(next, window, cx);
                        }
                        this.settings.projects.retain(|p| p.path != path);
                        this.touch(cx);
                    });
                    true
                })
        });
    }
}
