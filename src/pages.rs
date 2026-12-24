//! 批量测试页和环境变量页。

use crate::{
    app::*,
    i18n::{t, tf, tr},
    model::{Vars, is_secret},
    shell::{badge, millis, page_head, toast},
    store::Env,
};
use gpui_kit::{
    assets::IconName as Glyph,
    component::{
        button::{Button, ButtonVariants as _},
        checkbox::Checkbox,
        dialog::DialogButtonProps,
        input::{Input, InputState},
        tab::TabBar,
        *,
    },
    prelude::FluentBuilder as _,
    *,
};
use std::cell::Cell;

impl Roundtrip {
    // ---- 批量测试 ----

    pub fn tests_page(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let (good, bad, muted, line, idle) = (theme.green, theme.red, theme.muted_foreground, theme.border, theme.sidebar_accent);
        let all: Vec<_> = self.testable().map(|(id, e)| (id, e.name.clone(), e.badge().to_string(), e.asserts.len())).collect();
        let chosen: Vec<usize> = all.iter().map(|(id, ..)| *id).filter(|id| !self.runner.skip.contains(id)).collect();
        let results: Vec<_> = chosen.iter().map(|id| self.runner.results.get(id)).collect();
        let passed = results.iter().flatten().filter(|r| r.problem.is_none()).count();
        let failed = results.iter().flatten().count() - passed;
        let slowest = results.iter().flatten().map(|r| r.total.as_secs_f32()).fold(0.001, f32::max);
        let running = self.runner.task.is_some();
        let env = self.ws.envs.get(self.env_index()).map(|e| e.name.clone()).unwrap_or_default();
        let number = |n: usize, label: SharedString, color: Hsla| {
            v_flex().child(div().text_size(px(30.)).line_height(px(36.)).font_weight(FontWeight::SEMIBOLD).text_color(if n > 0 { color } else { muted }).child(n.to_string())).child(div().text_color(muted).child(label))
        };
        let head = page_head(t("批量测试"), tf("在“{}”环境依次发送，并检查每条断言", &[&env]), cx).child(
            Button::new("run")
                .map(|b| if running { b.outline().label(t("停止")) } else { b.primary().label(tf("运行 {} 个", &[&chosen.len().to_string()])) })
                .disabled(chosen.is_empty())
                .on_click(cx.listener(|this, _, _, cx| this.run_tests(cx))),
        );
        if all.is_empty() {
            return v_flex().size_full().child(head).child(crate::shell::empty(t("还没有可以测试的接口"), t("给请求加上断言，它就会出现在这里。"), cx));
        }
        let bars = h_flex().flex_1().gap(px(3.)).children(results.iter().map(|r| {
            div().flex_1().h(px(6.)).rounded_full().bg(match r {
                Some(r) if r.problem.is_none() => good,
                Some(_) => bad,
                None => idle,
            })
        }));
        let rows = all.into_iter().map(|(id, name, label, count)| {
            let result = self.runner.results.get(&id);
            let (text, color) = match result {
                _ if self.runner.now == Some(id) => (t("发送中").to_string(), muted),
                Some(RunResult { problem: None, .. }) => (t("通过").to_string(), good),
                Some(RunResult { problem: Some(why), .. }) => (tr(why), bad),
                None => (t("未运行").to_string(), muted),
            };
            h_flex()
                .id(("test", id))
                .min_h(px(38.))
                .py_2()
                .px_6()
                .gap_3()
                .flex_shrink_0()
                .border_b_1()
                .border_color(line)
                .child(Checkbox::new(("pick", id)).accessibility_label(tf("包含 {}", &[&name])).checked(!self.runner.skip.contains(&id)).on_change(cx.listener(move |this, on, _, cx| {
                    if *on { this.runner.skip.remove(&id) } else { this.runner.skip.insert(id) };
                    cx.notify();
                })))
                .child(
                    h_flex()
                        .id(("open-test", id))
                        .role(Role::Button)
                        .w(px(230.))
                        .gap_2()
                        .cursor_pointer()
                        .hover(|e| e.opacity(0.7))
                        .child(div().w(px(52.)).child(badge(&label, cx)))
                        .child(div().flex_1().min_w_0().truncate().child(name))
                        .on_click(cx.listener(move |this, _, window, cx| this.select(id, window, cx))),
                )
                .child(div().w(px(56.)).text_color(muted).child(match result {
                    Some(r) if r.count > 0 => format!("{}/{}", r.passed, r.count),
                    _ => tf("{} 条", &[&count.to_string()]),
                }))
                .child(h_flex().w(px(150.)).gap_2().when_some(result.filter(|r| !r.total.is_zero()), |e, r| {
                    e.child(div().h(px(5.)).w(px((r.total.as_secs_f32() / slowest * 72.).max(2.))).rounded_full().bg(cx.theme().link)).child(format!("{} ms", millis(r.total)))
                }))
                .child(div().flex_1().min_w_0().text_color(color).child(text))
        });
        let rows: Vec<_> = rows.collect();
        v_flex()
            .size_full()
            .child(head)
            .child(h_flex().px_6().pb_5().gap_8().border_b_1().border_color(line).child(number(passed, t("通过"), good)).child(number(failed, t("失败"), bad)).child(bars))
            .child(v_flex().id("tests").flex_1().min_h_0().overflow_y_scroll().children(rows))
    }

    // ---- 环境变量 ----

    pub fn envs_page(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let (muted, line) = (cx.theme().muted_foreground, cx.theme().border);
        let mono = cx.theme().mono_font_family.clone();
        let current = self.env_index();
        let many = self.ws.envs.len() > 1;
        let hint = v_flex()
            .child(t("请求里写 {{变量名}}，发送时换成当前环境里的值。比如测试和生产的地址不同，就各建一个环境，切换后同一个请求发到不同的地址。"))
            .child(t("名称里带 token、password、secret、key 的值存进系统钥匙串，不写入文件。"));
        let names: Vec<SharedString> = self.ws.envs.iter().map(|e| e.name.clone().into()).collect();
        let envs = TabBar::new("env-tabs").segmented().max_w_full().selected_index(current).children(names).on_click(cx.listener(|this, ix: &usize, window, cx| this.set_env(*ix, window, cx)));
        let bar = h_flex()
            .px_6()
            .pb_3()
            .gap_2()
            .flex_shrink_0()
            .child(div().flex_shrink_0().text_color(muted).child(t("当前环境")))
            .child(div().min_w_0().child(envs))
            .child(Button::new("edit-env").ghost().small().icon(Glyph::Pencil).tooltip(t("重命名环境")).on_click(cx.listener(move |this, _, window, cx| this.env_dialog(Some(current), window, cx))))
            .when(many || !self.env_rows.is_empty(), |e| e.child(Button::new("drop-env").ghost().small().icon(IconName::Close).tooltip(t("删除环境")).on_click(cx.listener(move |this, _, window, cx| this.drop_env(current, window, cx)))))
            .child(Button::new("add-env").outline().small().label(t("添加环境")).on_click(cx.listener(|this, _, window, cx| this.env_dialog(None, window, cx))));
        let row = || h_flex().px_6().py(px(6.)).gap_3().border_b_1().border_color(line).flex_shrink_0();
        let name_cell = || div().w(px(200.)).flex_shrink_0();
        let value_cell = || div().flex_1().min_w_0().max_w(px(560.));
        let titles = row().text_color(muted).child(name_cell().child(t("变量名"))).child(value_cell().child(t("值")));
        let drop_tip = if many { t("从所有环境删除这个变量") } else { t("删除变量") };
        let rows = self.env_rows.iter().enumerate().map(|(at, var)| {
            let secret = is_secret(&var.name);
            row()
                .child(name_cell().truncate().font_family(mono.clone()).child(var.name.clone()))
                .child(value_cell().font_family(mono.clone()).child(Input::new(&var.value).small().aria_label(var.name.clone())))
                .when(secret, |e| {
                    e.child(Button::new(("show-var", at)).ghost().xsmall().icon(if var.reveal { IconName::EyeOff } else { IconName::Eye }).tooltip(if var.reveal { t("隐藏") } else { t("显示") }).on_click(cx.listener(move |this, _, window, cx| {
                        let Some(row) = this.env_rows.get_mut(at) else { return };
                        row.reveal = !row.reveal;
                        let masked = !row.reveal;
                        row.value.update(cx, |s, cx| s.set_masked(masked, window, cx));
                        cx.notify();
                    })))
                })
                .child(Button::new(("drop-var", at)).ghost().xsmall().icon(IconName::Close).tooltip(drop_tip.clone()).on_click(cx.listener(move |this, _, window, cx| {
                    let Some(name) = this.env_rows.get(at).map(|r| r.name.clone()) else { return };
                    this.ws.forget_var(&name);
                    this.load_env_rows(window, cx);
                    this.touch(cx);
                })))
        });
        let rows: Vec<_> = rows.collect();
        let adding = row()
            .child(name_cell().child(Input::new(&self.new_var).small().aria_label(t("变量名"))))
            .child(value_cell().child(Input::new(&self.new_value).small().aria_label(t("值"))))
            .child(Button::new("add-var").outline().small().label(t("添加变量")).on_click(cx.listener(|this, _, window, cx| this.add_var(window, cx))));
        v_flex().size_full().child(page_head(t("环境变量"), hint, cx)).child(bar).child(
            v_flex().id("envs").flex_1().min_h_0().overflow_y_scroll().child(titles).children(rows).child(adding),
        )
    }

    fn env_dialog(&mut self, ix: Option<usize>, window: &mut Window, cx: &mut Context<Self>) {
        let old = ix.and_then(|ix| self.ws.envs.get(ix)).map(|e| e.name.clone()).unwrap_or_default();
        let name = cx.new(|cx| InputState::new(window, cx).placeholder(t("例如 预发")).default_value(old));
        let view = cx.entity();
        let first = Cell::new(true);
        window.open_alert_dialog(cx, move |alert, window, cx| {
            if first.replace(false) {
                name.update(cx, |s, cx| s.focus(window, cx));
            }
            let (input, view) = (name.clone(), view.clone());
            alert
                .title(if ix.is_some() { t("重命名环境") } else { t("添加环境") })
                .description(Input::new(&name).aria_label(t("名称")))
                .button_props(DialogButtonProps::default().show_cancel(true).ok_text(t("保存")).cancel_text(t("取消")))
                .on_ok(move |_, window, cx| {
                    let name = input.read(cx).value().trim().to_string();
                    view.update(cx, |this, cx| this.save_env(ix, name, window, cx))
                })
        });
    }

    /// 返回 true 才关掉弹窗。
    fn save_env(&mut self, ix: Option<usize>, name: String, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let taken = self.ws.envs.iter().enumerate().any(|(i, e)| e.name == name && Some(i) != ix);
        if name.is_empty() || taken {
            window.push_notification(toast(notification::NotificationType::Warning, if taken { t("已经有同名的环境") } else { t("名称不能为空") }), cx);
            return false;
        }
        match ix {
            Some(ix) => {
                let was = self.env_index() == ix;
                // 密钥按环境名存放，改名要连同密钥一起搬
                let vars = self.ws.envs[ix].vars.clone();
                self.ws.clear_env_secrets(ix);
                self.ws.envs[ix] = Env { name: name.clone(), vars };
                if was {
                    self.settings.env = name;
                }
            }
            None => {
                let vars: Vars = self.env_rows.iter().map(|r| (r.name.clone(), String::new())).collect();
                // 新建完就切过去，接着填值
                self.settings.env = name.clone();
                self.ws.envs.push(Env { name, vars });
            }
        }
        self.load_env_rows(window, cx);
        self.touch(cx);
        true
    }

    fn drop_env(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(name) = self.ws.envs.get(ix).map(|e| e.name.clone()) else { return };
        let view = cx.entity();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let (view, target) = (view.clone(), name.clone());
            alert
                .title(tf("删除环境“{}”？", &[&name]))
                .description(t("里面的变量和密钥会一起删除，不能撤销。"))
                .button_props(DialogButtonProps::default().show_cancel(true).ok_text(t("删除")).ok_variant(button::ButtonVariant::Danger).cancel_text(t("取消")))
                .on_ok(move |_, window, cx| {
                    view.update(cx, |this, cx| {
                        if let Some(ix) = this.ws.envs.iter().position(|e| e.name == target) {
                            this.ws.clear_env_secrets(ix);
                            this.ws.envs.remove(ix);
                            if this.ws.envs.is_empty() {
                                this.ws.envs.push(Env::blank());
                            }
                        }
                        this.load_env_rows(window, cx);
                        this.touch(cx);
                    });
                    true
                })
        });
    }
}
