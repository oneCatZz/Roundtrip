//! 右侧的响应面板：多种查看方式、断言结果、耗时，以及长连接的消息流。

use crate::{
    app::*,
    http::{Event, Response, Sent},
    i18n::{t, tf, tr},
    import::percent,
    model::{Op, Protocol, plain},
    request::{phase_color, phase_name},
    shell::{Route, empty, header, millis, panel, scene, send_keys, status_color, toast, toast_with},
};
use gpui_kit::{
    assets::IconName as Glyph,
    component::{
        button::{Button, ButtonVariants as _},
        input::Editor,
        tab::TabBar,
        table::{Column, DataTable, TableDelegate, TableState},
        *,
    },
    prelude::FluentBuilder as _,
    *,
};
use serde_json::Value;
use std::sync::Arc;

/// 一次能放进编辑器的上限，再大会拖慢界面。
const SHOWN: usize = 2 * 1024 * 1024;

#[derive(Default)]
pub struct Grid {
    pub columns: Vec<Column>,
    pub rows: Vec<Vec<SharedString>>,
}

impl TableDelegate for Grid {
    fn columns_count(&self, _: &App) -> usize {
        self.columns.len()
    }

    fn rows_count(&self, _: &App) -> usize {
        self.rows.len()
    }

    fn column(&self, ix: usize, _: &App) -> Column {
        self.columns[ix].clone()
    }

    fn render_td(&mut self, row: usize, col: usize, _: &mut Window, cx: &mut Context<TableState<Self>>) -> impl IntoElement {
        div().font_family(cx.theme().mono_font_family.clone()).truncate().child(self.rows.get(row).and_then(|r| r.get(col)).cloned().unwrap_or_default())
    }
}

type Sheet = (Vec<String>, Vec<Vec<String>>);

/// JSON 里第一个对象数组当作表格；没有就列出每个字段。
fn json_sheet(value: &Value) -> Sheet {
    fn rows(value: &Value) -> Option<&Vec<Value>> {
        match value {
            Value::Array(list) if !list.is_empty() && list.iter().all(Value::is_object) => Some(list),
            Value::Object(map) => map.values().find_map(rows),
            _ => None,
        }
    }
    if let Some(list) = rows(value) {
        let mut names: Vec<String> = vec![];
        for item in list.iter().filter_map(Value::as_object) {
            for key in item.keys() {
                if !names.contains(key) {
                    names.push(key.clone());
                }
            }
        }
        let cells = list.iter().map(|item| names.iter().map(|n| item.get(n).map(plain).unwrap_or_default()).collect()).collect();
        return (names, cells);
    }
    fn flatten(prefix: &str, value: &Value, out: &mut Vec<Vec<String>>) {
        match value {
            Value::Object(map) if !map.is_empty() => map.iter().for_each(|(k, v)| flatten(&if prefix.is_empty() { k.clone() } else { format!("{prefix}.{k}") }, v, out)),
            other => out.push(vec![prefix.into(), plain(other)]),
        }
    }
    let mut out = vec![];
    flatten("", value, &mut out);
    (vec![t("名称").into(), t("值").into()], out)
}

/// 支持引号、引号里的逗号和换行。
fn csv_sheet(text: &str) -> Sheet {
    let (mut rows, mut row, mut cell, mut quoted) = (vec![], vec![], String::new(), false);
    let mut chars = text.trim_start_matches('\u{feff}').chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' if quoted && chars.peek() == Some(&'"') => {
                chars.next();
                cell.push('"');
            }
            '"' if quoted => quoted = false,
            '"' if cell.is_empty() => quoted = true,
            ',' if !quoted => row.push(std::mem::take(&mut cell)),
            '\r' if !quoted && chars.peek() == Some(&'\n') => {}
            '\n' if !quoted => {
                row.push(std::mem::take(&mut cell));
                rows.push(std::mem::take(&mut row));
            }
            c => cell.push(c),
        }
    }
    if !cell.is_empty() || !row.is_empty() {
        row.push(cell);
        rows.push(row);
    }
    if rows.is_empty() { (vec![], vec![]) } else { (rows.remove(0), rows) }
}

fn hex_dump(bytes: &[u8]) -> String {
    let lines = bytes.chunks(16).take(4096).enumerate().map(|(i, chunk)| {
        let hex: String = chunk.iter().map(|b| format!("{b:02x} ")).collect();
        let text: String = chunk.iter().map(|b| if b.is_ascii_graphic() || *b == b' ' { *b as char } else { '.' }).collect();
        format!("{:06x}  {hex:<48} {text}", i * 16)
    });
    lines.collect::<Vec<_>>().join("\n")
}

/// 截到上限以内，且不切断字符。
fn clip(text: &str) -> &str {
    if text.len() <= SHOWN {
        return text;
    }
    let mut end = SHOWN;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

fn kind(response: &Response) -> String {
    response.header("content-type").unwrap_or_default().split(';').next().unwrap_or_default().trim().to_ascii_lowercase()
}

fn image_format(kind: &str) -> Option<ImageFormat> {
    Some(match kind {
        "image/png" => ImageFormat::Png,
        "image/jpeg" | "image/jpg" => ImageFormat::Jpeg,
        "image/gif" => ImageFormat::Gif,
        "image/webp" => ImageFormat::Webp,
        "image/bmp" => ImageFormat::Bmp,
        "image/svg+xml" => ImageFormat::Svg,
        _ => return None,
    })
}

/// 这个响应有哪些查看方式，第一个是默认。
pub fn views(response: &Response) -> &'static [BodyView] {
    let kind = kind(response);
    if response.body.len() <= SHOWN && serde_json::from_slice::<serde::de::IgnoredAny>(&response.body).is_ok() {
        &[BodyView::Pretty, BodyView::Table, BodyView::Raw]
    } else if kind.ends_with("csv") {
        &[BodyView::Table, BodyView::Raw, BodyView::Hex]
    } else if kind == "image/svg+xml" {
        &[BodyView::Image, BodyView::Raw, BodyView::Hex]
    } else if image_format(&kind).is_some() {
        &[BodyView::Image, BodyView::Hex]
    } else if std::str::from_utf8(&response.body).is_ok() {
        &[BodyView::Raw, BodyView::Hex]
    } else {
        &[BodyView::Hex]
    }
}

/// 响应头里的文件名。优先用能写中文的 `filename*`，还原编码后只取最后一段，防止带路径。
fn file_name(response: &Response) -> Option<String> {
    let header = response.header("content-disposition")?;
    let (mut plain, mut coded, mut quoted) = (None, None, false);
    // 引号里的分号是名字的一部分
    let parts = header.split(|c: char| {
        quoted ^= c == '"';
        c == ';' && !quoted
    });
    for part in parts {
        let Some((key, value)) = part.split_once('=') else { continue };
        let value = value.trim().trim_matches('"');
        match key.trim().to_ascii_lowercase().as_str() {
            "filename" => plain = Some(value),
            // 形如 UTF-8''%E4%B8%AD.doc
            "filename*" => coded = Some(value.splitn(3, '\'').nth(2).unwrap_or(value)),
            _ => {}
        }
    }
    let name = percent(coded.or(plain)?);
    let name = name.rsplit(['/', '\\']).next()?;
    // 太长的名字会被截断，扩展名要留住
    let short = match name.rsplit_once('.') {
        Some((stem, extension)) if name.chars().count() > 80 && extension.len() < 10 => format!("{}.{extension}", stem.chars().take(70).collect::<String>()),
        _ => name.to_string(),
    };
    (!name.is_empty()).then(|| crate::store::file_name(&short))
}

impl Roundtrip {
    fn done(&self) -> Option<&Outcome> {
        match self.exchanges.get(&self.current?)? {
            Exchange::Done(outcome) => Some(outcome),
            _ => None,
        }
    }

    /// 准备当前查看方式需要的内容；用不到的清空，不留着上一次的响应。
    pub fn show_response(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.image = None;
        let (mut text, mut grid) = (String::new(), Grid::default());
        if let Some(Exchange::Done(outcome)) = self.current.and_then(|id| self.exchanges.get(&id)) {
            let body = &outcome.response.body;
            if !outcome.views.contains(&self.view) {
                self.view = outcome.views[0];
            }
            match self.view {
                BodyView::Pretty => text = serde_json::from_slice::<Value>(body).and_then(|v| serde_json::to_string_pretty(&v)).unwrap_or_default(),
                BodyView::Raw => text = clip(&String::from_utf8_lossy(body)).to_string(),
                BodyView::Hex => text = hex_dump(body),
                BodyView::Table => {
                    let (names, rows) = match serde_json::from_slice::<Value>(body) {
                        Ok(value) => json_sheet(&value),
                        Err(_) => csv_sheet(&String::from_utf8_lossy(body)),
                    };
                    let width = |ix: usize, name: &str| {
                        let widest = rows.iter().take(50).filter_map(|r| r.get(ix)).map(|c| cells(c)).chain([cells(name)]).max().unwrap_or(4);
                        px((widest.min(44) as f32) * 8.2 + 28.)
                    };
                    grid.columns = names.iter().enumerate().map(|(ix, name)| Column::new(format!("{ix}"), name.clone()).width(width(ix, name))).collect();
                    grid.rows = rows.into_iter().map(|r| r.into_iter().map(|c| c.chars().take(300).collect::<String>().into()).collect()).collect();
                }
                BodyView::Image => self.image = image_format(&kind(&outcome.response)).map(|format| Arc::new(Image::from_bytes(format, body.clone()))),
            }
        }
        self.response.update(cx, |s, cx| s.set_value(text, window, cx));
        self.grid.update(cx, |table, cx| {
            *table.delegate_mut() = grid;
            table.refresh(cx);
        });
    }

    pub fn response_panel(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let id = self.current.unwrap_or_default();
        let protocol = self.endpoint().map(|e| e.protocol).unwrap_or_default();
        let frame = panel(cx).size_full().flex().flex_col();
        if protocol.is_live() {
            return frame.child(self.stream_view(id, protocol, cx));
        }
        let outcome = match self.exchanges.get(&id) {
            Some(Exchange::Done(outcome)) => outcome,
            Some(Exchange::Failed(message)) => {
                let missing = message.starts_with("变量 ");
                return frame.child(scene(Some(Route::Broken), t("请求失败"), tr(message), cx).when(missing, |e| {
                    e.child(Button::new("fix-env").primary().mt_3().label(t("去设置环境变量")).on_click(cx.listener(|this, _, _, cx| this.go(Page::Envs, cx))))
                }));
            }
            Some(_) => return frame.child(scene(Some(Route::Moving), t("等待响应"), t("随时可以点“取消”。"), cx)),
            None => return frame.child(scene(Some(Route::Idle), t("还没有响应"), tf("点“发送”，或按 {}", &[send_keys()]), cx)),
        };
        let response = &outcome.response;
        let events = self.streams.contains_key(&id);
        let color = status_color(response.status, cx);
        let muted = cx.theme().muted_foreground;
        let passed = outcome.checks.iter().filter(|(_, c)| c.ok).count();
        let checks: SharedString = if outcome.checks.is_empty() { t("断言") } else { format!("{} {passed}/{}", t("断言"), outcome.checks.len()).into() };
        let tabs = [ResTab::Body, ResTab::Headers, ResTab::Request, ResTab::Asserts, ResTab::Time];
        let bar = TabBar::new("response-tabs").underline().w_full().flex_shrink_0().px_3().selected_index(self.res_tab as usize).children([t("响应体"), t("响应头"), t("实际请求"), checks, t("耗时")]).on_click(cx.listener(move |this, ix: &usize, _, cx| {
            this.res_tab = tabs[*ix];
            cx.notify();
        }));
        let content = match self.res_tab {
            ResTab::Body if events => self.stream_view(id, protocol, cx).into_any_element(),
            ResTab::Body => self.body_view(outcome, cx).into_any_element(),
            ResTab::Headers => list("response-headers", response.headers.iter().map(|(k, v)| pair_row(k.clone(), v.clone(), cx)), cx).into_any_element(),
            ResTab::Request => self.sent_view(&outcome.sent, cx).into_any_element(),
            ResTab::Asserts if events => empty(t("事件流不检查断言"), t("断言要等响应收完才能检查。"), cx).into_any_element(),
            ResTab::Asserts if outcome.checks.is_empty() => empty(t("还没有断言"), t("在左侧“断言”里添加，每次发送都会自动检查。"), cx).into_any_element(),
            ResTab::Asserts => list(
                "checks",
                outcome.checks.iter().map(|(a, c)| {
                    let (mark, tone) = if c.ok { ("✓", cx.theme().green) } else { ("✕", cx.theme().red) };
                    let what = if a.op == Op::Exists { format!("{} {}", a.source, t(a.op.label())) } else { format!("{} {} {}", a.source, t(a.op.label()), a.expect) };
                    let got = c.got.as_ref().map_or_else(|| t("没有这个值").to_string(), |g| tf("实际 {}", &[&g.chars().take(80).collect::<String>()]));
                    row(cx).child(div().text_color(tone).child(mark)).child(div().flex_1().min_w_0().child(what)).child(div().max_w(relative(0.5)).truncate().text_color(if c.ok { muted } else { tone }).child(got))
                }),
                cx,
            )
            .into_any_element(),
            ResTab::Time => self.time_view(response, cx).into_any_element(),
        };
        frame
            .child(
                bar.suffix(
                    h_flex()
                        .gap_2()
                        .flex_shrink_0()
                        .child(
                            h_flex()
                                .px_2()
                                .py(px(2.))
                                .gap(px(6.))
                                .rounded_full()
                                .bg(color.opacity(0.12))
                                .child(div().size(px(7.)).rounded_full().bg(color))
                                .child(div().text_color(color).font_weight(FontWeight::SEMIBOLD).child(format!("{} {}", response.status, response.reason))),
                        )
                        .when(!events, |e| e.child(div().text_color(muted).child(size_text(response.body.len())))),
                ),
            )
            .child(div().flex_1().min_h_0().child(content))
    }

    /// 变量替换以后真正发出去的内容，包括自动补上的请求头。
    fn sent_view(&self, sent: &Sent, cx: &App) -> impl IntoElement {
        let body: String = sent.body.chars().take(20_000).collect();
        let clipped = body.len() < sent.body.len();
        v_flex()
            .id("sent-request")
            .size_full()
            .overflow_y_scroll()
            .font_family(cx.theme().mono_font_family.clone())
            .child(row(cx).child(div().flex_1().min_w_0().font_weight(FontWeight::SEMIBOLD).child(sent.line.clone())))
            .children(sent.headers.iter().map(|(k, v)| pair_row(k.clone(), v.clone(), cx)))
            .when(!body.is_empty(), |e| e.child(div().flex_shrink_0().px_3().py_2().child(body)))
            .when(clipped, |e| e.child(div().px_3().pb_2().text_color(cx.theme().muted_foreground).child(t("内容较长，只显示开头"))))
    }

    fn body_view(&self, outcome: &Outcome, cx: &mut Context<Self>) -> impl IntoElement {
        let response = &outcome.response;
        if response.body.is_empty() {
            return empty(t("没有响应体"), t("服务端没有返回内容。"), cx);
        }
        let list = outcome.views;
        let names = list.iter().map(|v| match v {
            BodyView::Pretty => t("格式化"),
            BodyView::Table => t("表格"),
            BodyView::Raw => t("原文"),
            BodyView::Hex => t("十六进制"),
            BodyView::Image => t("图片"),
        });
        let bar = TabBar::new("views").segmented().small().selected_index(list.iter().position(|v| *v == self.view).unwrap_or(0)).children(names.collect::<Vec<_>>()).on_click(cx.listener(move |this, ix: &usize, window, cx| {
            this.view = list[*ix];
            this.show_response(window, cx);
            cx.notify();
        }));
        let clipped = (self.view == BodyView::Raw && response.body.len() > SHOWN) || (self.view == BodyView::Hex && response.body.len() > 65536);
        let content = match self.view {
            BodyView::Image => match &self.image {
                Some(image) => div().size_full().p_5().flex().items_center().justify_center().child(img(image.clone()).max_w_full().max_h_full().object_fit(ObjectFit::Contain)).into_any_element(),
                None => div().into_any_element(),
            },
            BodyView::Table => DataTable::new(&self.grid).bordered(false).accessibility_label(t("表格")).into_any_element(),
            _ => Editor::new(&self.response).font(self.code_font(cx)).appearance(false).readonly(true).h_full().aria_label(t("响应体")).into_any_element(),
        };
        v_flex()
            .size_full()
            .child(
                h_flex()
                    .px_2()
                    .pt_2()
                    .gap_2()
                    .flex_shrink_0()
                    .child(bar)
                    .child(div().flex_1().min_w_0().truncate().text_color(cx.theme().muted_foreground).child(if clipped { t("内容较长，只显示开头").to_string() } else { file_name(response).unwrap_or_default() }))
                    .child(Button::new("save-body").ghost().small().icon(Glyph::Download).tooltip(t("保存到本地")).on_click(cx.listener(|this, _, window, cx| this.save_body(window, cx))))
                    .child(Button::new("copy-body").ghost().small().icon(IconName::Copy).tooltip(t("复制响应体")).on_click(cx.listener(|this, _, window, cx| {
                        let Some(outcome) = this.done() else { return };
                        let text = match this.view {
                            BodyView::Pretty | BodyView::Hex => this.response.read(cx).value().to_string(),
                            _ => String::from_utf8_lossy(&outcome.response.body).into_owned(),
                        };
                        this.copy(text, "已复制响应体", window, cx);
                    }))),
            )
            .child(div().flex_1().min_h_0().pt_1().child(content))
    }

    fn save_body(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(response) = self.done().map(|o| o.response.clone()) else { return };
        let extension = match kind(&response).as_str() {
            "application/json" => "json",
            "text/html" => "html",
            "text/csv" => "csv",
            "image/png" => "png",
            "image/jpeg" => "jpg",
            "image/svg+xml" => "svg",
            "application/pdf" => "pdf",
            _ => "txt",
        };
        let name = file_name(&response).unwrap_or_else(|| format!("response.{extension}"));
        let folder = dirs::download_dir().or_else(dirs::home_dir).unwrap_or_default();
        let path = cx.prompt_for_new_path(&folder, Some(&name));
        cx.spawn_in(window, async move |_, cx| {
            let Ok(Ok(Some(path))) = path.await else { return };
            let saved = std::fs::write(&path, &response.body);
            cx.update(|window, cx| match saved {
                Ok(()) => {
                    let shown = path.display().to_string();
                    let note = toast_with(notification::NotificationType::Success, t("已保存，点击打开所在位置"), Some(shown.into()));
                    window.push_notification(note.on_click(move |_, _, cx| cx.reveal_path(&path)), cx)
                }
                Err(e) => window.push_notification(toast(notification::NotificationType::Error, tf("保存失败：{}", &[&e.to_string()])), cx),
            })
            .ok();
        })
        .detach();
    }

    fn time_view(&self, response: &Response, cx: &App) -> impl IntoElement {
        let total = response.total().as_secs_f32().max(1e-6);
        let mut start = 0f32;
        let line = |name: SharedString, bar: Option<Div>, value: String| {
            h_flex().gap_3().child(div().w(px(76.)).text_color(cx.theme().muted_foreground).child(name)).child(div().flex_1().h(px(6.)).relative().children(bar)).child(div().w(px(70.)).text_right().child(value))
        };
        let rows: Vec<_> = response
            .timing
            .iter()
            .map(|(phase, d)| {
                let share = d.as_secs_f32() / total;
                let bar = div().absolute().h_full().rounded_full().left(relative(start.min(0.995))).w(relative(share.max(0.005))).bg(phase_color(*phase, response.status, cx));
                start += share;
                line(phase_name(*phase), Some(bar), format!("{} ms", millis(*d)))
            })
            .collect();
        v_flex().p_4().gap_3().children(rows).child(line(t("合计"), None, format!("{} ms", millis(response.total()))).font_weight(FontWeight::SEMIBOLD))
    }

    fn stream_view(&self, id: usize, protocol: Protocol, cx: &mut Context<Self>) -> impl IntoElement {
        let stream = self.streams.get(&id);
        let messages = stream.map_or(&[][..], |s| &s.messages);
        let connected = stream.is_some_and(|s| s.connected);
        let waiting = stream.is_some_and(|s| s.live.is_some()) && !connected;
        let (muted, tone) = (cx.theme().muted_foreground, if connected { cx.theme().green } else { cx.theme().muted_foreground });
        let title = if protocol == Protocol::Ws { t("消息") } else { t("事件") };
        let content = if messages.is_empty() {
            let (title, hint) = if protocol == Protocol::Ws { (t("还没有消息"), t("点“连接”后，收到的内容会按时间排在这里。")) } else { (t("还没有事件"), t("新收到的事件会排在这里。")) };
            scene(Some(if waiting { Route::Moving } else { Route::Idle }), title, hint, cx).into_any_element()
        } else {
            v_flex().id("messages").size_full().overflow_y_scroll().track_scroll(&self.stream_scroll).children(messages.iter().map(|m| self.message(m, cx))).into_any_element()
        };
        v_flex()
            .size_full()
            .child(
                header(cx)
                    .px_3()
                    .child(div().font_weight(FontWeight::SEMIBOLD).child(title))
                    .child(div().text_color(muted).child(tf("{} 条", &[&messages.len().to_string()])))
                    .child(div().flex_1())
                    .child(div().size(px(7.)).rounded_full().bg(tone))
                    .child(div().text_color(tone).child(if connected { t("连接保持中") } else if waiting { t("正在连接") } else { t("未连接") }))
                    .when(!messages.is_empty(), |e| {
                        e.child(Button::new("clear").ghost().small().label(t("清空")).on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(stream) = this.streams.get_mut(&id) {
                                stream.messages.clear();
                            }
                            cx.notify();
                        })))
                    }),
            )
            .child(div().flex_1().min_h_0().child(content))
    }

    fn message(&self, message: &Message, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let (mono, muted) = (theme.mono_font_family.clone(), theme.muted_foreground);
        let key = message.id;
        let (mark, color, name, text) = match &message.event {
            Event::Open => ("·", muted, "", t("已连接").to_string()),
            Event::Closed(why) if why.is_empty() => ("·", muted, "", t("连接已断开").to_string()),
            Event::Closed(why) => ("·", theme.red, "", tr(why)),
            Event::In(name, text) => ("↓", theme.green, name.as_str(), text.clone()),
            Event::Out(text) => ("↑", theme.link, "", text.clone()),
        };
        let note = matches!(message.event, Event::Open | Event::Closed(_));
        let short: String = text.chars().take(400).map(|c| if c == '\n' { ' ' } else { c }).collect();
        let line = h_flex()
            .id(("message", key))
            .px_3()
            .py(px(7.))
            .gap_2()
            .border_b_1()
            .border_color(theme.border)
            .font_family(mono)
            .child(div().w(px(14.)).text_color(color).child(mark))
            .when(!name.is_empty(), |e| e.child(div().text_color(theme.magenta).child(name.to_string())))
            .child(div().flex_1().min_w_0().truncate().when(note, |e| e.text_color(color)).child(short))
            .child(div().text_color(muted).child(message.at.clone()));
        if note {
            return line.into_any_element();
        }
        let line = line
            .role(Role::Button)
            .cursor_pointer()
            .hover(|e| e.bg(theme.accent))
            .child(Icon::new(if message.open { IconName::ChevronDown } else { IconName::ChevronRight }).size_3().text_color(muted))
            .on_click(cx.listener(move |this, _, _, cx| this.edit_message(key, |m| m.open = !m.open, cx)));
        if !message.open {
            return line.into_any_element();
        }
        let value = serde_json::from_str::<Value>(&text).ok().filter(|v| v.is_object() || v.is_array());
        let body = match &value {
            Some(value) if !message.raw => serde_json::to_string_pretty(value).unwrap_or_default(),
            _ => text.clone(),
        };
        let styles = if value.is_some() { json_colors(&body, cx) } else { vec![] };
        let detail = v_flex()
            .bg(cx.theme().muted)
            .border_b_1()
            .border_color(cx.theme().border)
            .p_2()
            .gap_2()
            .child(
                h_flex()
                    .justify_between()
                    .when(value.is_some(), |e| {
                        e.child(TabBar::new(("message-view", key)).segmented().small().selected_index(message.raw as usize).children([t("格式化"), t("原文")]).on_click(cx.listener(move |this, ix: &usize, _, cx| {
                            let raw = *ix == 1;
                            this.edit_message(key, |m| m.raw = raw, cx);
                        })))
                    })
                    .child(Button::new(("copy-message", key)).ghost().small().label(t("复制")).on_click(cx.listener(move |this, _, window, cx| this.copy(text.clone(), "已复制", window, cx)))),
            )
            .child(div().px_2().font(self.code_font(cx)).text_size(px(self.settings.code.size)).child(StyledText::new(body).with_highlights(styles)));
        v_flex().child(line).child(detail).into_any_element()
    }

    fn edit_message(&mut self, key: usize, change: impl FnOnce(&mut Message), cx: &mut Context<Self>) {
        if let Some(message) = self.current.and_then(|id| self.streams.get_mut(&id)).and_then(|s| s.messages.iter_mut().find(|m| m.id == key)) {
            change(message);
        }
        cx.notify();
    }
}

/// 给短小的 JSON 上色，展开消息时用。
pub fn json_colors(text: &str, cx: &App) -> Vec<(std::ops::Range<usize>, HighlightStyle)> {
    let theme = cx.theme();
    let bytes = text.as_bytes();
    let mut out = vec![];
    let mut i = 0;
    let style = |color| HighlightStyle { color: Some(color), ..Default::default() };
    while i < bytes.len() {
        let start = i;
        match bytes[i] {
            b'"' => {
                i += 1;
                while i < bytes.len() && bytes[i] != b'"' {
                    i += if bytes[i] == b'\\' { 2 } else { 1 };
                }
                i = (i + 1).min(bytes.len());
                let key = text[i..].trim_start().starts_with(':');
                out.push((start..i, style(if key { theme.link } else { theme.green })));
            }
            b'-' | b'0'..=b'9' => {
                while i < bytes.len() && matches!(bytes[i], b'-' | b'+' | b'.' | b'e' | b'E' | b'0'..=b'9') {
                    i += 1;
                }
                out.push((start..i, style(theme.yellow)));
            }
            b'a'..=b'z' => {
                while i < bytes.len() && bytes[i].is_ascii_lowercase() {
                    i += 1;
                }
                out.push((start..i, style(theme.magenta)));
            }
            _ => i += 1,
        }
    }
    out
}

fn cells(text: &str) -> usize {
    text.chars().take(60).map(|c| if c as u32 > 0x2e80 { 2 } else { 1 }).sum()
}

fn size_text(size: usize) -> String {
    match size {
        0..1024 => format!("{size} B"),
        1024..1048576 => format!("{:.1} KB", size as f32 / 1024.),
        _ => format!("{:.1} MB", size as f32 / 1048576.),
    }
}

fn row(cx: &App) -> Div {
    h_flex().items_start().px_3().py_2().gap_3().border_b_1().border_color(cx.theme().border)
}

fn pair_row(name: String, value: String, cx: &App) -> Div {
    row(cx).child(div().w(px(160.)).flex_shrink_0().text_color(cx.theme().muted_foreground).child(name)).child(div().flex_1().min_w_0().child(value))
}

fn list(id: &'static str, rows: impl Iterator<Item = Div>, cx: &App) -> impl IntoElement {
    v_flex().id(id).size_full().overflow_y_scroll().font_family(cx.theme().mono_font_family.clone()).children(rows.collect::<Vec<_>>())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test; // gpui 也导出了一个 test
    use serde_json::json;

    fn response(kind: &str, body: &[u8]) -> Response {
        Response { status: 200, reason: String::new(), headers: vec![("Content-Type".into(), kind.into()), ("Content-Disposition".into(), "attachment; filename=\"../a/b.csv\"".into())], body: body.into(), timing: vec![] }
    }

    #[test]
    fn sheets() {
        let (names, rows) = json_sheet(&json!({"total": 1, "data": [{"a": 1}, {"a": 2, "b": {"c": "x"}}]}));
        assert_eq!((names, rows[1].clone()), (vec!["a".into(), "b".into()], vec!["2".into(), "{\"c\":\"x\"}".into()]));
        assert_eq!(json_sheet(&json!({"a": {"b": [1]}})).1, [["a.b", "[1]"]]);
        let (names, rows) = csv_sheet("\u{feff}a,b\r\n\"x, \"\"y\"\"\n2\",3\n,\n");
        assert_eq!((names, rows), (vec!["a".to_string(), "b".into()], vec![vec!["x, \"y\"\n2".to_string(), "3".into()], vec!["".into(), "".into()]]));
    }

    #[test]
    fn view_choice() {
        assert_eq!(views(&response("text/plain", b"{\"a\":1}"))[0] as u8, BodyView::Pretty as u8);
        assert!(views(&response("text/csv; charset=utf-8", b"a,b"))[0] == BodyView::Table);
        assert!(views(&response("image/png", &[137, 80, 255]))[0] == BodyView::Image);
        assert!(views(&response("application/octet-stream", &[0, 159, 146]))[0] == BodyView::Hex);
        assert_eq!(file_name(&response("text/csv", b"")).as_deref(), Some("b.csv"));
        assert!(hex_dump(b"AB\n").starts_with("000000  41 42 0a ") && hex_dump(b"AB\n").ends_with(" AB."));
        assert!(clip(&"茶".repeat(SHOWN)).len() <= SHOWN);
    }
}
