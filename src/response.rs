//! 右侧的响应面板：多种查看方式、断言结果、耗时，以及长连接的消息流。

use crate::{
    app::*,
    body::{Content, Sink},
    history::Visit,
    http::{Event, Phase, Response, Sent},
    i18n::{t, tf, tr},
    import::percent,
    lines::{self, Index, Lines},
    model::{self, Assert, Extract, Op, Protocol, is_secret, plain},
    request::{phase_color, phase_name},
    shell::{Route, elapsed, empty, header, panel, scene, segments, send_keys, status_color, toast, toast_with},
};
use gpui_kit::{
    assets::IconName as Glyph,
    base::{SelectableText, v_resizable},
    component::{
        button::{Button, ButtonVariants as _},
        diff::{Diff, DiffFile, DiffState},
        input::{Editor, EditorState, Input, default_context_menu},
        menu::{DropdownMenu as _, PopupMenuItem},
        resizable::resizable_panel,
        tab::TabBar,
        tooltip::Tooltip,
        table::{Column, DataTable, TableDelegate, TableState},
        *,
    },
    prelude::FluentBuilder as _,
    *,
};
use serde_json::Value;
use std::{borrow::Cow, sync::Arc};

/// 一次能放进编辑器的上限，再大会拖慢界面，改用只画看得见的行的 `Lines`。
const SHOWN: usize = 2 * 1024 * 1024;
/// 编辑器里单独一行的上限；压缩成一行的 JSON 很容易超过。
const LONGEST: usize = 64 * 1024;
/// 不超过这么大就直接在界面线程准备，快到感觉不出来，也不会闪一下。
const INSTANT: usize = 128 * 1024;
/// CSV 做成表格的上限。
const CSV: usize = 20 * 1024 * 1024;
/// 按 JSON 处理、整个复制到剪贴板的上限。
pub const HANDLED: usize = 64 * 1024 * 1024;

/// 消息超过这么长，就换成只画看得见的行的控件；一次画完整条，每次重绘都要重新排版。
const INLINE: usize = 8 * 1024;

/// 展开的长消息。
pub enum Big {
    Editor(Entity<EditorState>),
    Lines(Lines),
}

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

/// 整理好、可以直接放到界面上的响应体。
enum Ready {
    Filtered(Box<Ready>, usize),
    Text(String),
    Lines(Index),
    Grid(Grid),
    Image(Arc<RenderImage>),
    /// 图片解码不了。
    Broken,
    /// JSON 里没有这个路径。
    Missing,
}

/// 按查看方式整理响应体；大的要放在后台做。
/// `path` 不为空时，只留下 JSON 里这个路径的内容。
fn prepare(response: &Response, view: BodyView, path: &str, svg: SvgRenderer) -> Ready {
    let body = &response.body;
    match view {
        BodyView::Pretty => {
            let mut out = Sink::default();
            if !path.is_empty() {
                let Some((part, count)) = lines::pick(body, path) else { return Ready::Missing };
                let done = lines::pretty(&part, &mut out).and_then(|()| out.finish());
                return Ready::Filtered(Box::new(text(done.unwrap_or_else(|_| part.into()))), count);
            }
            let done = lines::pretty(body, &mut out).and_then(|()| out.finish());
            text(done.unwrap_or_else(|_| body.clone()))
        }
        BodyView::Raw => text(body.clone()),
        BodyView::Hex => Ready::Text(hex_dump(body)),
        BodyView::Table => {
            let (names, rows) = match serde_json::from_slice::<Value>(body) {
                Ok(value) => json_sheet(&value),
                Err(_) => csv_sheet(&String::from_utf8_lossy(body)),
            };
            let width = |ix: usize, name: &str| {
                let widest = rows.iter().take(50).filter_map(|r| r.get(ix)).map(|c| cells(c)).chain([cells(name)]).max().unwrap_or(4);
                px((widest.min(44) as f32) * 8.2 + 28.)
            };
            let columns = names.iter().enumerate().map(|(ix, name)| Column::new(format!("{ix}"), name.clone()).width(width(ix, name))).collect();
            let rows = rows.into_iter().map(|r| r.into_iter().map(|c| c.chars().take(300).collect::<String>().into()).collect()).collect();
            Ready::Grid(Grid { columns, rows })
        }
        BodyView::Image => {
            let decoded = image_format(&kind(response)).and_then(|format| Image::from_bytes(format, body.to_vec()).to_image_data(svg).ok());
            decoded.map_or(Ready::Broken, Ready::Image)
        }
    }
}

fn text(content: Content) -> Ready {
    if content.len() <= SHOWN && content.split(|b| *b == b'\n').all(|line| line.len() <= LONGEST) {
        return Ready::Text(String::from_utf8_lossy(&content).into_owned());
    }
    Ready::Lines(Index::new(content))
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
    if response.body.len() <= HANDLED && serde_json::from_slice::<serde::de::IgnoredAny>(&response.body).is_ok() {
        // 表格要把每一格都放进内存，太大的不提供
        if response.body.len() <= SHOWN { &[BodyView::Pretty, BodyView::Table, BodyView::Raw] } else { &[BodyView::Pretty, BodyView::Raw] }
    } else if kind.ends_with("csv") && response.body.len() <= CSV {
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

/// 两次响应的对比。
pub struct Versus {
    other: usize,
    title: String,
    state: Option<Entity<DiffState>>,
    /// 对比不了，或者没有差别。
    note: Option<&'static str>,
    _task: Option<Task<()>>,
}

/// 用来对比的文字；JSON 先排好版，免得只是换行不同。
fn comparable(body: &Content) -> Result<String, &'static str> {
    if body.len() > SHOWN {
        return Err("超过 2 MB 的响应不能对比");
    }
    let mut out = vec![];
    if serde_json::from_slice::<serde::de::IgnoredAny>(body).is_err() || lines::pretty(body, &mut out).is_err() {
        out = body.to_vec();
    }
    if !out.is_empty() && !out.ends_with(b"\n") {
        out.push(b'\n');
    }
    String::from_utf8(out).map_err(|_| "响应不是文字，不能对比")
}

fn difference(old: &Content, new: &Content) -> Result<Vec<DiffFile>, &'static str> {
    let (old, new) = (comparable(old)?, comparable(new)?);
    if old == new {
        return Err("两次的响应体一样");
    }
    let diff = similar::TextDiff::configure().timeout(std::time::Duration::from_secs(3)).diff_lines(&old, &new);
    let patch = diff.unified_diff().context_radius(3).header("a/response.json", "b/response.json").to_string();
    DiffFile::parse(&patch).map_err(|_| "响应不是文字，不能对比")
}

impl Roundtrip {
    fn done(&self) -> Option<&Outcome> {
        match self.shown()? {
            Exchange::Done(outcome) => Some(outcome),
            _ => None,
        }
    }

    /// 准备当前查看方式需要的内容；用不到的清空，不留着上一次的响应。
    pub fn show_response(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // 换了内容，上一次还没整理完的就不要了
        self.preparing = None;
        self.path = self.json_path(cx);
        let Some(Exchange::Done(outcome)) = self.shown() else {
            return self.place(Ready::Text(String::new()), window, cx);
        };
        if !outcome.views.contains(&self.view) {
            let first = outcome.views[0];
            self.view = first;
            self.path = self.json_path(cx);
        }
        let Some(outcome) = self.done() else { return };
        let (response, view, path, svg) = (outcome.response.clone(), self.view, self.path.clone(), cx.svg_renderer());
        // 图片文件再小，解码后也可能很大
        if response.body.len() <= INSTANT && view != BodyView::Image {
            return self.place(prepare(&response, view, &path, svg), window, cx);
        }
        self.place(Ready::Text(String::new()), window, cx);
        self.preparing = Some(cx.spawn_in(window, async move |this, cx| {
            let ready = cx.background_spawn(async move { prepare(&response, view, &path, svg) }).await;
            this.update_in(cx, |this, window, cx| {
                this.preparing = None;
                this.place(ready, window, cx);
                cx.notify();
            })
            .ok();
        }));
    }

    fn place(&mut self, ready: Ready, window: &mut Window, cx: &mut Context<Self>) {
        self.matches = None;
        if let Some(image) = self.image.take() {
            // 解码后的图片比文件大得多，换走时把显存里的也释放掉
            cx.drop_image(image, Some(window));
        }
        self.lines = None;
        self.missed = matches!(ready, Ready::Missing);
        let (mut text, mut grid) = (String::new(), Grid::default());
        match ready {
            Ready::Text(value) => text = value,
            Ready::Lines(index) => self.lines = Some(Lines::new(index)),
            Ready::Grid(value) => grid = value,
            Ready::Image(image) => self.image = Some(image),
            Ready::Broken | Ready::Missing => {}
            Ready::Filtered(content, count) => {
                self.place(*content, window, cx);
                self.matches = Some(count);
                return;
            }
        }
        self.response.update(cx, |s, cx| s.set_value(text, window, cx));
        self.grid.update(cx, |table, cx| {
            *table.delegate_mut() = grid;
            table.refresh(cx);
        });
        self.search(cx);
    }

    // ---- 搜索和筛选 ----

    /// 搜索框里写的是 `$.` 开头的路径，而且正在看排好版的 JSON。
    fn json_path(&self, cx: &App) -> String {
        let text = self.find.read(cx).value();
        let text = text.trim();
        if self.view == BodyView::Pretty && text.starts_with('$') && text.len() > 1 { text.into() } else { String::new() }
    }

    pub fn find_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.json_path(cx) != self.path { self.show_response(window, cx) } else { self.search(cx) }
        cx.notify();
    }

    /// 标出搜索框里的文字。
    fn search(&mut self, cx: &mut Context<Self>) {
        self.finding = None;
        let query = self.find.read(cx).value().to_string();
        let query = if self.path.is_empty() && query != "$" { query } else { String::new() };
        let Some(lines) = &mut self.lines else {
            return self.response.update(cx, |s, cx| {
                if query.is_empty() {
                    return s.close_search(cx);
                }
                s.set_search_query(query, true, cx);
                // 退一处再进一处，停在原来那处，同时滚到看得见的地方
                s.previous_search_match(cx);
                s.next_search_match(cx);
            });
        };
        if query.is_empty() {
            return lines.mark(vec![]);
        }
        let text = lines.text().clone();
        self.finding = Some(cx.spawn(async move |this, cx| {
            let spots = cx.background_spawn(async move { lines::search(&text, &query) }).await;
            this.update(cx, |this, cx| {
                this.finding = None;
                if let Some(lines) = &mut this.lines {
                    lines.mark(spots);
                }
                cx.notify();
            })
            .ok();
        }));
    }

    /// 跳到下一处或上一处，到头了从另一头继续。
    pub fn find_next(&mut self, forward: bool, cx: &mut Context<Self>) {
        match &mut self.lines {
            Some(lines) if lines.found() > 0 => {
                let count = lines.found();
                lines.go((lines.now + if forward { 1 } else { count - 1 }) % count);
            }
            Some(_) => {}
            None => self.response.update(cx, |s, cx| {
                if forward { s.next_search_match(cx) } else { s.previous_search_match(cx) };
                cx.notify();
            }),
        }
        cx.notify();
    }

    /// 焦点移到搜索框。
    pub fn focus_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.page == Page::Request && self.done().is_some_and(|o| !o.response.body.is_empty()) {
            self.res_tab = ResTab::Body;
            if self.view == BodyView::Table {
                self.view = BodyView::Raw;
                self.show_response(window, cx);
            }
            self.find_open = true;
            self.find.update(cx, |s, cx| s.focus(window, cx));
            cx.notify();
        }
    }

    fn close_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.find_open = false;
        self.find.update(cx, |s, cx| s.set_value("", window, cx));
        self.find_changed(window, cx);
        window.blur(cx);
    }

    fn find_box(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let query = self.find.read(cx).value();
        let searching = !query.is_empty() && query != "$" && self.path.is_empty() && !self.missed;
        let label = match &self.lines {
            _ if self.finding.is_some() => "…".into(),
            Some(lines) if lines.found() == 0 => "0/0".into(),
            Some(lines) => format!("{}/{}{}", lines.now + 1, lines.found(), if lines.found() == lines::MOST { "+" } else { "" }),
            None => self.response.read(cx).search_session().matcher.label(),
        };
        let no_hits = label == "0/0";
        let step = |id: &'static str, icon, tip: SharedString, forward: bool, cx: &mut Context<Self>| Button::new(id).ghost().xsmall().icon(icon).disabled(!searching || no_hits || self.finding.is_some()).tooltip(tip).on_click(cx.listener(move |this, _, _, cx| this.find_next(forward, cx)));
        h_flex()
            .absolute().top_2().right_4()
            .w(px(356.)).max_w(relative(0.9))
            .p_1().rounded(cx.theme().radius_lg)
            .bg(cx.theme().popover).text_color(cx.theme().popover_foreground)
            .border_1().border_color(cx.theme().border).shadow_md()
            .gap_1()
            .capture_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    this.close_find(window, cx);
                    cx.stop_propagation();
                }
            }))
            .child(div().min_w_0().flex_1().child(Input::new(&self.find).small().cleanable(true).aria_label(t("搜索响应体"))))
            // 搜索和路径筛选共用右侧空间，切换模式或命中数变化时输入框不移动。
            .child(
                h_flex().w(px(104.)).max_w(relative(0.42)).flex_shrink_0().justify_end().gap_1()
                    .font_family(cx.theme().mono_font_family.clone())
                    .when(self.path.is_empty(), |e| {
                        e.when(searching, |e| e.child(crate::shell::full_label("find-count", label).text_color(if no_hits { cx.theme().red } else { cx.theme().muted_foreground })))
                            .child(step("find-previous", IconName::ChevronUp, format!("{}  Shift+Enter", t("上一处")).into(), false, cx))
                            .child(step("find-next", IconName::ChevronDown, format!("{}  Enter", t("下一处")).into(), true, cx))
                    })
                    .when(self.missed, |e| e.child(div().text_color(cx.theme().red).child("0")))
                    .when_some(self.matches, |e, n| {
                        e.child(crate::shell::full_label("filter-count", tf("{} 项", &[&n.to_string()])))
                            .child(Button::new("save-filter").ghost().small().icon(Glyph::Download).tooltip(t("保存筛选结果"))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    let data = this.lines.as_ref().map_or_else(|| Content::from(this.response.read(cx).value().to_string().into_bytes()), |lines| lines.text().clone());
                                    this.save_response_file("filtered.json", move |path| std::fs::write(path, &*data), window, cx);
                                })))
                    }),
            )
            .child(Button::new("close-find").ghost().xsmall().icon(IconName::Close).tooltip("Esc")
                .on_click(cx.listener(|this, _, window, cx| this.close_find(window, cx))))
    }

    // ---- 看历史记录和对比 ----

    /// 和同一个接口的另一次响应对比，旧的在前。
    fn compare(&mut self, other: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(past) = self.past_visit() else { return };
        let (Exchange::Done(outcome), Some(visit)) = (&past.content, self.history.get(other)) else { return };
        let title = |visit: &Visit| format!("{} · {}", visit.when(false), visit.status.unwrap_or_default());
        let (this_body, older) = (outcome.response.body.clone(), other < past.visit.key);
        let (from, to) = if older { (title(visit), title(&past.visit)) } else { (title(&past.visit), title(visit)) };
        let loaded = self.history.load(visit, String::new());
        let task = cx.spawn_in(window, async move |this, cx| {
            let loaded = loaded.await;
            let made = cx
                .background_spawn(async move {
                    let Ok(Ok((_, Ok(outcome)))) = loaded else { return Err("这条历史记录读不出来") };
                    let other = outcome.response.body;
                    if older { difference(&other, &this_body) } else { difference(&this_body, &other) }
                })
                .await;
            this.update(cx, |this, cx| {
                let made = made.map(|files| cx.new(|cx| DiffState::new(files, cx)));
                if let Some(versus) = &mut this.versus {
                    match made {
                        Ok(state) => versus.state = Some(state),
                        Err(note) => versus.note = Some(note),
                    }
                }
                cx.notify();
            })
            .ok();
        });
        self.versus = Some(Versus { other, title: format!("{from}  →  {to}"), state: None, note: None, _task: Some(task) });
        cx.notify();
    }

    /// 看历史记录时顶上的一条：说明这是哪一次，可以重发、对比和返回。
    fn past_bar(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let Past { visit, content, .. } = self.past_visit()?;
        let mut others: Vec<(usize, String)> = vec![];
        if matches!(content, Exchange::Done(_)) {
            let same = self.history.visits.iter().filter(|v| v.id == visit.id && v.key != visit.key && v.size.is_some());
            others.extend(same.filter_map(|v| Some((v.key, format!("{}  {}", v.when(false), v.status?)))));
        }
        let target = self.env_name();
        let environment = |name: &str| if name.is_empty() { t("无环境").to_string() } else { name.to_string() };
        let changed = visit.environment.as_ref().is_some_and(|old| old != &target);
        let route = match &visit.environment {
            Some(old) if changed => format!("{} → {}", environment(old), environment(&target)),
            _ => tf("重发至 {}", &[&environment(&target)]),
        };
        let tone = if changed { cx.theme().yellow } else { crate::shell::env_color(self.safety().color, cx).unwrap_or(cx.theme().foreground) };
        let chosen = self.versus.as_ref().map(|v| v.other);
        let view = cx.entity();
        let versus = Button::new("compare").ghost().small().label(t("对比")).dropdown_caret(true).disabled(others.is_empty()).tooltip(if others.is_empty() { t("这个接口还没有别的响应可以对比") } else { t("和另一次响应对比") }).dropdown_menu(move |menu, _, _| {
            others.iter().fold(menu.scrollable(true).max_h(px(360.)), |menu, (key, label)| {
                let (view, key) = (view.clone(), *key);
                menu.item(PopupMenuItem::new(label.clone()).checked(chosen == Some(key)).on_click(move |_, window, cx| view.update(cx, |this, cx| this.compare(key, window, cx))))
            })
        });
        Some(
            h_flex()
                .pl_3()
                .pr_2()
                .py_1()
                .gap_1()
                .flex_shrink_0()
                .bg(cx.theme().muted)
                .child(div().flex_1().min_w_0().truncate().child(tf("历史记录 {}", &[&visit.when(false)])))
                .child(div().id("replay-env").max_w(relative(0.4)).truncate().text_color(tone).child(route.clone())
                    .tooltip(move |window, cx| Tooltip::new(route.clone()).build(window, cx)))
                .child(versus)
                .child(Button::new("resend").ghost().small().label(t("重新发送")).tooltip(t("按当时的内容再发一次，变量用现在的值")).on_click(cx.listener(|this, _, window, cx| this.resend(window, cx))))
                .child(Button::new("leave-past").ghost().small().label(t("回到最新")).on_click(cx.listener(|this, _, window, cx| this.leave_past(window, cx)))),
        )
    }

    fn versus_view(&self, versus: &Versus, cx: &mut Context<Self>) -> impl IntoElement {
        let stats = versus.state.as_ref().map(|state| state.read(cx).files().iter().fold((0, 0), |(a, d), f| (a + f.additions(), d + f.deletions())));
        let (good, bad) = (cx.theme().green, cx.theme().red);
        let content = match (&versus.state, versus.note) {
            (Some(state), _) => Diff::new(state).header_visible(false).size_full().into_any_element(),
            (_, Some(note)) => empty(t(note), "", cx).into_any_element(),
            _ => div().into_any_element(),
        };
        v_flex()
            .size_full()
            .child(
                header(cx)
                    .px_3()
                    .child(div().flex_1().min_w_0().truncate().child(versus.title.clone()))
                    .children(stats.map(|(added, removed)| h_flex().gap_2().child(div().text_color(good).child(format!("+{added}"))).child(div().text_color(bad).child(format!("−{removed}")))))
                    .child(Button::new("close-diff").ghost().small().icon(IconName::Close).tooltip(t("关闭对比")).on_click(cx.listener(|this, _, _, cx| {
                        this.versus = None;
                        cx.notify();
                    }))),
            )
            .child(div().flex_1().min_h_0().font(self.code_font(cx)).text_size(px(self.settings.code.size)).child(content))
    }

    pub fn response_panel(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let id = self.current.unwrap_or_default();
        let protocol = self.endpoint().map(|e| e.protocol).unwrap_or_default();
        let frame = panel(cx).size_full().flex().flex_col().children(self.past_bar(cx));
        if let Some(versus) = self.versus.as_ref().filter(|_| self.past_visit().is_some()) {
            return frame.child(div().flex_1().min_h_0().child(self.versus_view(versus, cx)));
        }
        if protocol.is_live() {
            return frame.child(self.stream_view(id, protocol, cx));
        }
        let outcome = match self.shown() {
            Some(Exchange::Done(outcome)) => outcome,
            Some(Exchange::Failed(message)) => {
                let missing = message.starts_with("变量 ");
                // 代理和证书的问题要到设置里改
                let network = ["TLS 证书", "代理", "连不上代理", "对方不是 SOCKS5", "读不到证书文件"].iter().any(|word| message.contains(word));
                return frame.child(
                    scene(Some(Route::Broken), t("请求失败"), tr(message), cx)
                        .when(missing, |e| e.child(Button::new("fix-env").primary().mt_3().label(t("去设置环境变量")).on_click(cx.listener(|this, _, _, cx| this.go(Page::Envs, cx)))))
                        .when(network, |e| e.child(Button::new("fix-network").primary().mt_3().label(t("去设置代理和证书")).on_click(cx.listener(|this, _, _, cx| {
                            this.go(Page::Settings, cx);
                            // 这几项在设置页的最后
                            this.prefs.scroll.scroll_to_bottom();
                        })))),
                );
            }
            Some(Exchange::Sending { since, .. }) => {
                let took = since.elapsed();
                return frame.child(scene(Some(Route::Moving), t("等待响应"), t("随时可以点“取消”。"), cx)
                    .when(self.waiting(id), |e| e.child(div().mt_2().font_family(cx.theme().mono_font_family.clone()).child(format!("{:.1} s", took.as_secs_f32())))));
            }
            None => return frame.child(scene(Some(Route::Idle), t("还没有响应"), tf("点“发送”，或按 {}", &[send_keys()]), cx)),
        };
        let response = &outcome.response;
        let events = self.past_visit().is_none() && self.streams.contains_key(&id);
        let color = status_color(response.status, cx);
        // 窗口窄的时候只留状态码和耗时，给左边的标签让位置
        let wide = window.viewport_size().width >= px(1100.);
        let status = if wide { format!("{} {}", response.status, response.reason) } else { response.status.to_string() };
        let muted = cx.theme().muted_foreground;
        let passed = outcome.checks.iter().filter(|(_, c)| c.ok).count();
        let checks: SharedString = if outcome.checks.is_empty() { t("断言") } else { format!("{} {passed}/{}", t("断言"), outcome.checks.len()).into() };
        let sent: SharedString = if outcome.hops.is_empty() { t("实际请求") } else { format!("{} ↪{}", t("实际请求"), outcome.hops.len()).into() };
        let tabs = [ResTab::Body, ResTab::Headers, ResTab::Request, ResTab::Asserts, ResTab::Time];
        let bar = TabBar::new("response-tabs").underline().w_full().flex_shrink_0().px_3().selected_index(self.res_tab as usize).children([t("响应体"), t("响应头"), sent, checks, t("耗时")]).on_click(cx.listener(move |this, ix: &usize, _, cx| {
            this.res_tab = tabs[*ix];
            cx.notify();
        }));
        let content = match self.res_tab {
            ResTab::Body if events => self.stream_view(id, protocol, cx).into_any_element(),
            ResTab::Body => self.body_view(outcome, cx).into_any_element(),
            ResTab::Headers => list("response-headers", response.headers.iter().enumerate().map(|(ix, (k, v))| pair_row(ix, k.clone(), v.clone(), cx)), cx).into_any_element(),
            ResTab::Request => self.sent_view(outcome, cx).into_any_element(),
            ResTab::Asserts if events => empty(t("事件流不检查断言"), t("断言要等响应收完才能检查。"), cx).into_any_element(),
            ResTab::Asserts if outcome.checks.is_empty() && outcome.extracted.is_empty() => empty(t("还没有断言"), t("在左侧“断言”里添加，每次发送都会自动检查。"), cx).into_any_element(),
            ResTab::Asserts => list(
                "checks",
                outcome.checks.iter().map(|(a, c)| {
                    let (mark, tone) = if c.ok { ("✓", cx.theme().green) } else { ("✕", cx.theme().red) };
                    let what = if !a.op.expects() { format!("{} {}", a.source, t(a.op.label())) } else { format!("{} {} {}", a.source, t(a.op.label()), a.expect) };
                    let got = c.got.as_ref().map_or_else(|| t("没有这个值").to_string(), |g| tf("实际 {}", &[&g.chars().take(80).collect::<String>()]));
                    row(cx).child(div().text_color(tone).child(mark)).child(div().flex_1().min_w_0().child(what)).child(div().max_w(relative(0.5)).truncate().text_color(if c.ok { muted } else { tone }).child(got))
                }).chain(outcome.extracted.iter().map(|x| {
                    let (mark, tone) = if x.value.is_some() { ("✓", cx.theme().green) } else { ("✕", cx.theme().red) };
                    let got = match &x.value {
                        Some(_) if is_secret(&x.rule.name) => "••••••".into(),
                        Some(value) => value.chars().take(80).collect(),
                        None => t("没有这个值").to_string(),
                    };
                    row(cx).child(div().text_color(tone).child(mark)).child(div().flex_1().min_w_0().child(format!("{} → {{{{{}}}}}", x.rule.source, x.rule.name))).child(div().max_w(relative(0.5)).truncate().text_color(if x.value.is_some() { muted } else { tone }).child(got))
                })),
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
                                .child(div().text_color(color).font_weight(FontWeight::SEMIBOLD).child(status)),
                        )
                        .child(div().font_family(cx.theme().mono_font_family.clone()).text_color(muted).child(elapsed(response.total())))
                        .when(wide && !events, |e| e.child(div().font_family(cx.theme().mono_font_family.clone()).text_color(muted).child(size_text(response.body.len())))),
                ),
            )
            .child(div().flex_1().min_h_0().child(content))
    }

    /// 变量替换以后真正发出去的内容，包括自动补上的请求头。
    fn sent_view(&self, outcome: &Outcome, cx: &mut Context<Self>) -> impl IntoElement {
        let (sent, hops, muted): (&Sent, _, _) = (&outcome.sent, &outcome.hops, cx.theme().muted_foreground);
        let hops = hops.iter().enumerate().map(|(ix, hop)| row(cx).child(div().text_color(status_color(hop.status, cx)).child(hop.status.to_string())).child(div().flex_1().min_w_0().child(selectable(("hop", ix), format!("{} {}", hop.method, hop.url)))).child(div().text_color(muted).child(elapsed(hop.time))));
        let hops: Vec<_> = hops.collect();
        let body: String = sent.body.chars().take(20_000).collect();
        let clipped = body.len() < sent.body.len();
        // 界面上只显示开头，复制的是完整内容
        let copy = Button::new("copy-sent-body").ghost().xsmall().icon(if self.did_copy("sent", 0) { IconName::CircleCheck } else { IconName::Copy }).label(t("复制请求体")).on_click(cx.listener(|this, _, _, cx| {
            if let Some(outcome) = this.done() {
                this.copy_inline("sent", 0, outcome.sent.body.clone(), cx);
            }
        }));
        v_flex()
            .id("sent-request")
            .focusable()
            .size_full()
            .overflow_y_scroll()
            .font_family(cx.theme().mono_font_family.clone())
            .when(!hops.is_empty(), |e| e.child(row(cx).text_color(muted).child(tf("经过 {} 次重定向", &[&hops.len().to_string()]))).children(hops).child(row(cx).text_color(muted).child(t("最后发出的请求"))))
            .child(row(cx).child(div().flex_1().min_w_0().font_weight(FontWeight::SEMIBOLD).child(selectable("line", sent.line.clone()))))
            .children(sent.headers.iter().enumerate().map(|(ix, (k, v))| pair_row(ix, k.clone(), v.clone(), cx)))
            .when(!body.is_empty(), |e| {
                e.child(h_flex().flex_shrink_0().px_3().pt_2().justify_between().child(div().text_color(muted).child(t("请求体"))).child(copy)).child(div().flex_shrink_0().px_3().py_2().child(selectable("body", body)))
            })
            .when(clipped, |e| e.child(div().px_3().pb_2().text_color(cx.theme().muted_foreground).child(t("内容较长，只显示开头"))))
    }

    fn body_view(&self, outcome: &Outcome, cx: &mut Context<Self>) -> impl IntoElement {
        let response = &outcome.response;
        if response.body.is_empty() {
            return empty(t("没有响应体"), t("服务端没有返回内容。"), cx);
        }
        let searchable = matches!(self.view, BodyView::Pretty | BodyView::Raw | BodyView::Hex);
        let list = outcome.views;
        let names = list.iter().map(|v| match v {
            BodyView::Pretty => t("格式化"),
            BodyView::Table => t("表格"),
            BodyView::Raw => t("原文"),
            BodyView::Hex => t("十六进制"),
            BodyView::Image => t("图片"),
        });
        let bar = segments("views", list.iter().position(|v| *v == self.view).unwrap_or(0), names, cx).small().on_click(cx.listener(move |this, ix: &usize, window, cx| {
            this.view = list[*ix];
            this.show_response(window, cx);
            cx.notify();
        }));
        let clipped = self.view == BodyView::Hex && response.body.len() > 65536;
        let note = if clipped { Some(t("内容较长，只显示开头").to_string()) } else { file_name(response) };
        let content = match self.view {
            // 一般几十毫秒就好，内容特别大时才值得说一声
            _ if self.preparing.is_some() && response.body.len() > 8 * 1024 * 1024 => scene(Some(Route::Moving), t("正在整理内容"), t("响应比较大，马上就好。"), cx).into_any_element(),
            _ if self.preparing.is_some() => div().into_any_element(),
            _ if self.missed => empty(t("没有匹配的内容"), t("路径写成 $.data[0].id 这样，用 * 表示每一项，比如 $.data[*].id。"), cx).into_any_element(),
            BodyView::Image => match &self.image {
                Some(image) => div().size_full().p_5().flex().items_center().justify_center().child(img(image.clone()).max_w_full().max_h_full().object_fit(ObjectFit::Contain)).into_any_element(),
                None => empty(t("图片显示不了"), t("内容可能不完整，或者格式和响应头写的不一样。"), cx).into_any_element(),
            },
            BodyView::Table => DataTable::new(&self.grid).bordered(false).accessibility_label(t("表格")).into_any_element(),
            _ if let Some(lines) = &self.lines => lines.view(self.code_font(cx), t("响应体"), cx).into_any_element(),
            _ => {
                let view = cx.entity();
                let editor = Editor::new(&self.response).font(self.code_font(cx)).appearance(false).readonly(true).h_full().aria_label(t("响应体"));
                editor
                    .context_menu(move |menu, _, cx| {
                        let this = view.read(cx);
                        let menu = match this.value_here(cx) {
                            Some((path, json)) => {
                                let mut menu = menu.menu(t("复制值"), Box::new(CopyJsonValue));
                                if path.rsplit_once('.').is_some_and(|(_, key)| !key.contains('[')) {
                                    menu = menu.menu(t("复制字段名"), Box::new(CopyJsonKey));
                                }
                                menu = menu.menu(t("复制 JSONPath"), Box::new(CopyJsonPath));
                                if Self::parent_object(&json, &path).is_some() {
                                    menu = menu.menu(t("复制所在对象"), Box::new(CopyJsonObject));
                                }
                                if path != "$" && !path.contains('*') {
                                    menu = menu.menu(t("用此字段筛选"), Box::new(FilterJsonHere));
                                }
                                menu.separator().menu(tf("用 {} 添加断言", &[&path]), Box::new(AssertHere)).menu(tf("把 {} 提取成变量", &[&path]), Box::new(ExtractHere)).separator()
                            }
                            None => menu,
                        };
                        default_context_menu(menu, this.response.read(cx).context_menu_capabilities())
                    })
                    .into_any_element()
            }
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
                    .child(div().flex_1().min_w_0().truncate().text_color(cx.theme().muted_foreground).children(note))
                    .when(searchable, |e| e.child(Button::new("open-find").ghost().small().icon(Glyph::Search)
                        .selected(self.find_open).tooltip(crate::shell::shortcut(t("搜索响应体"), "F"))
                        .on_click(cx.listener(|this, _, window, cx| {
                            if this.find_open { this.close_find(window, cx) } else { this.focus_find(window, cx) }
                        }))))
                    .child(Button::new("save-body").ghost().small().icon(if self.matches.is_some() { Glyph::File } else { Glyph::Download }).tooltip(t("保存完整响应")).on_click(cx.listener(|this, _, window, cx| this.save_body(window, cx))))
                    .child(Button::new("copy-body").ghost().small().icon(if self.did_copy("body", 0) { IconName::CircleCheck } else { IconName::Copy })
                        .disabled(self.missed || self.preparing.is_some())
                        .tooltip(if self.matches.is_some() { t("复制筛选结果") } else { t("复制响应体") }).on_click(cx.listener(|this, _, window, cx| {
                        let Some(outcome) = this.done() else { return };
                        let source = this.lines.as_ref().map_or(&outcome.response.body, Lines::text);
                        let text = match this.view {
                            _ if this.preparing.is_some() => return,
                            BodyView::Pretty | BodyView::Hex if this.lines.is_none() => this.response.read(cx).value().to_string(),
                            _ if source.len() > HANDLED => {
                                return window.push_notification(toast(notification::NotificationType::Warning, t("内容太大，请保存到本地查看")), cx);
                            }
                            _ => String::from_utf8_lossy(source).into_owned(),
                        };
                        this.copy_inline("body", 0, text, cx);
                    }))),
            )
            .child(div().relative().flex_1().min_h_0().pt_1().child(content)
                .when(searchable && self.find_open, |e| e.child(self.find_box(cx))))
    }

    /// 返回路径和根对象，右键菜单还要读取上层对象。
    fn value_here(&self, cx: &App) -> Option<(String, Value)> {
        // 按路径筛选以后看到的不是完整的内容，位置对不上
        if !self.path.is_empty() || self.lines.is_some() || !matches!(self.view, BodyView::Pretty | BodyView::Raw) {
            return None;
        }
        let response = &self.done()?.response;
        let state = self.response.read(cx);
        let json: Value = serde_json::from_slice(&response.body).ok()?;
        let path = model::path_at(&state.value(), state.context_menu_offset().unwrap_or_else(|| state.cursor()))?;
        model::lookup(&json, &path)?;
        Some((path, json))
    }

    pub fn parent_object<'a>(json: &'a Value, mut path: &str) -> Option<&'a Value> {
        while let Some(at) = path.rfind(['.', '[']) {
            path = &path[..at];
            if let Some(object) = model::lookup(json, path).filter(|v| v.is_object()) {
                return Some(object);
            }
        }
        None
    }

    pub fn copy_json_here(&self, window: &mut Window, cx: &mut Context<Self>, select: impl FnOnce(&Value, &str) -> Option<String>) {
        let Some((path, json)) = self.value_here(cx) else { return };
        if let Some(text) = select(&json, &path) {
            self.copy(text, "已复制", window, cx);
        }
    }

    pub fn filter_json_here(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((path, _)) = self.value_here(cx) else { return };
        self.view = BodyView::Pretty;
        self.find.update(cx, |s, cx| s.set_value(path, window, cx));
        self.find_changed(window, cx);
        self.focus_find(window, cx);
    }

    /// 用右键点到的值加一条断言：单个的值要相等，对象和数组只要存在。
    pub fn assert_here(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((source, json)) = self.value_here(cx) else { return };
        let value = model::lookup(&json, &source).filter(|v| !v.is_object() && !v.is_array()).map(plain);
        let op = if value.is_some() { Op::Eq } else { Op::Exists };
        let row = self.assert_row(&Assert { source, op, expect: value.unwrap_or_default() }, window, cx);
        self.asserts.push(row);
        self.req_tab = ReqTab::Asserts;
        self.touch(cx);
    }

    /// 把右键点到的值提取成变量，变量名先用字段名。
    pub fn extract_here(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((source, _)) = self.value_here(cx) else { return };
        let name = source.rsplit('.').next().and_then(|part| part.split('[').next()).filter(|name| *name != "$" && model::is_name(name)).unwrap_or("value").to_string();
        let row = self.extract_row(&Extract { name, source }, window, cx);
        row.name.update(cx, |s, cx| s.focus(window, cx));
        self.extracts.push(row);
        self.req_tab = ReqTab::Extracts;
        self.touch(cx);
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
        self.save_response_file(&name, move |path| std::fs::write(path, &*response.body), window, cx);
    }

    fn save_response_file(&self, name: &str, write: impl FnOnce(&std::path::Path) -> std::io::Result<()> + Send + 'static, window: &mut Window, cx: &mut Context<Self>) {
        let folder = dirs::download_dir().or_else(dirs::home_dir).unwrap_or_default();
        let path = cx.prompt_for_new_path(&folder, Some(name));
        cx.spawn_in(window, async move |_, cx| {
            let Ok(Ok(Some(path))) = path.await else { return };
            let target = path.clone();
            let saved = cx.background_spawn(async move { write(&target) }).await;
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
                line(phase_name(*phase), Some(bar), elapsed(*d))
            })
            .collect();
        // 新建的连接至少会有建立连接这一段
        let reused = !response.timing.iter().any(|(phase, _)| *phase == Phase::Tcp);
        let retried = response.timing.iter().any(|(phase, _)| *phase == Phase::Retry);
        let note = if retried {
            Some(t("上一个请求留下的连接已经失效，换了新连接重新发送。"))
        } else if reused {
            Some(t("复用了已有的连接，没有查找主机和建立连接的耗时。"))
        } else {
            None
        };
        v_flex().p_4().gap_3().children(rows).children(note.map(|note| div().text_color(cx.theme().muted_foreground).child(note))).child(line(t("合计"), None, elapsed(response.total())).font_weight(FontWeight::SEMIBOLD))
    }

    fn raw_actions(&self, id: usize, cx: &mut Context<Self>) -> Div {
        let copy = Button::new("copy-sse").ghost().xsmall().icon(if self.did_copy("sse", id) { IconName::CircleCheck } else { IconName::Copy }).tooltip(t("复制原文"))
            .on_click(cx.listener(move |this, _, window, cx| {
                let Some(raw) = this.streams.get(&id).and_then(|s| s.raw.as_ref()) else { return };
                let snapshot = raw.snapshot();
                cx.spawn_in(window, async move |this, cx| {
                    let text = cx.background_spawn(async move { snapshot.text() }).await;
                    this.update_in(cx, |this, window, cx| match text {
                        Ok(text) => this.copy_inline("sse", id, text, cx),
                        Err(e) => window.push_notification(toast(notification::NotificationType::Error, e.to_string()), cx),
                    }).ok();
                }).detach();
            }));
        let view = cx.entity();
        let export = Button::new("export-sse").ghost().small().label(t("导出原文")).dropdown_caret(true)
            .dropdown_menu(move |menu, _, _| {
                ["response.sse", "response.txt"].into_iter().fold(menu, |menu, name| {
                    let view = view.clone();
                    menu.item(PopupMenuItem::new(name).on_click(move |_, window, cx| view.update(cx, |this, cx| {
                        let Some(raw) = this.streams.get(&id).and_then(|s| s.raw.as_ref()) else { return };
                        let snapshot = raw.snapshot();
                        this.save_response_file(name, move |path| snapshot.write_to(std::fs::File::create(path)?), window, cx);
                    })))
                })
            });
        h_flex().gap_1().child(copy).child(export)
    }

    fn stream_view(&self, id: usize, protocol: Protocol, cx: &mut Context<Self>) -> impl IntoElement {
        let stream = self.streams.get(&id);
        let messages = stream.map_or(&[][..], |s| &s.messages);
        let connected = stream.is_some_and(|s| s.connected);
        let waiting = stream.is_some_and(|s| s.live.is_some()) && !connected;
        let (muted, tone) = (cx.theme().muted_foreground, if connected { cx.theme().green } else { cx.theme().muted_foreground });
        let title = if protocol == Protocol::Ws { t("消息") } else { t("事件") };
        let raw = stream.and_then(|s| s.raw.as_ref());
        let raw_view = stream.and_then(|s| s.raw_view.as_ref());
        let failure = match messages.last().map(|m| &m.event) {
            Some(Event::Closed(why)) if raw_view.is_some() && !why.is_empty() => Some(tr(why)),
            _ => None,
        };
        let content = if let (Some(raw), Some(view)) = (raw, raw_view) {
            view.render(raw, self.code_font(cx), cx).into_any_element()
        } else if messages.is_empty() {
            let (title, hint) = if protocol == Protocol::Ws { (t("还没有消息"), t("点“连接”后，收到的内容会按时间排在这里。")) } else { (t("还没有事件"), t("新收到的事件会排在这里。")) };
            scene(Some(if waiting { Route::Moving } else { Route::Idle }), title, hint, cx).into_any_element()
        } else if let Some(stream) = stream {
            let shared = protocol != Protocol::Ws;
            let target = cx.weak_entity();
            let list = v_flex().id(("messages", id)).size_full().overflow_y_scroll().track_scroll(&stream.scroll)
                .on_scroll(move |_, window, _| {
                    let target = target.clone();
                    window.on_next_frame(move |_, cx| {
                        target.update(cx, |this, cx| {
                            let Some(stream) = this.streams.get_mut(&id) else { return };
                            if stream.unread > 0 && stream.near_bottom() {
                                stream.unread = 0;
                                cx.notify();
                            }
                        }).ok();
                    });
                })
                .children(messages.iter().map(|m| self.message(m, shared, cx)));
            if shared {
                let detail = match messages.iter().find(|m| m.open) {
                    Some(message) => self.message_detail(message, true, cx),
                    None => div().size_full().flex().items_center().justify_center().text_color(muted).child(t("选择事件查看详情")).into_any_element(),
                };
                v_resizable("sse-events")
                    .with_handle_appearance(std::rc::Rc::new(|handle, _, cx| {
                        let color = if handle.is_active() { cx.theme().primary } else { cx.theme().sidebar_accent };
                        Some(div().absolute().left(relative(0.5)).ml(px(-18.)).w(px(36.)).h(px(3.)).top(px(2.)).rounded_full().bg(color).into_any_element())
                    }))
                    .child(resizable_panel().size_range(px(72.)..px(4000.)).child(div().size_full().pb_1().child(list)))
                    .child(resizable_panel().size_range(px(96.)..px(4000.)).child(div().size_full().pt_1().child(detail)))
                    .into_any_element()
            } else {
                list.into_any_element()
            }
        } else {
            div().into_any_element()
        };
        v_flex()
            .size_full()
            .child(
                header(cx)
                    .px_3()
                    .when(raw.is_none(), |e| e.child(div().font_weight(FontWeight::SEMIBOLD).child(title.clone())))
                    .when(raw.is_some(), |e| e.child(
                        segments("sse-view", raw_view.is_some() as usize, [title, t("原文")], cx).small()
                            .on_click(cx.listener(move |this, ix: &usize, _, cx| {
                                let Some(stream) = this.streams.get_mut(&id) else { return };
                                if *ix == 0 {
                                    stream.raw_view = None;
                                } else if stream.raw_view.is_none() {
                                    stream.raw_view = Some(crate::sse::View::new());
                                }
                                cx.notify();
                            }))
                    ))
                    .when(raw_view.is_none() && stream.is_none_or(|s| s.unread == 0), |e| e.child(div().font_family(cx.theme().mono_font_family.clone()).text_color(muted).child(tf("{} 条", &[&messages.len().to_string()]))))
                    .when(raw_view.is_some(), |e| e.child(self.raw_actions(id, cx)))
                    .children(stream.filter(|s| raw_view.is_none() && s.unread > 0).map(|s| {
                        Button::new("latest").ghost().xsmall().label(tf("↓ {} 条新消息", &[&s.unread.to_string()]))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(stream) = this.streams.get_mut(&id) {
                                    stream.scroll.scroll_to_bottom();
                                    stream.unread = 0;
                                    cx.notify();
                                }
                            }))
                    }))
                    .child(div().flex_1())
                    .child(div().size(px(7.)).rounded_full().bg(tone))
                    .child(div().text_color(tone).child(if connected { t("连接保持中") } else if waiting { t("正在连接") } else { t("未连接") }))
                    .when(raw.is_some() || !messages.is_empty(), |e| {
                        e.child(Button::new("clear").ghost().small().label(t("清空")).on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(stream) = this.streams.get_mut(&id) {
                                stream.messages.clear();
                                stream.unread = 0;
                                if let Some(raw) = &stream.raw { raw.clear(); }
                                if stream.raw_view.is_some() {
                                    stream.raw_view = Some(crate::sse::View::new());
                                }
                            }
                            cx.notify();
                        })))
                    }),
            )
            .children(failure.map(|why| div().px_3().py_1().text_color(cx.theme().red).child(why)))
            .child(div().flex_1().min_h_0().child(content))
    }

    fn message(&self, message: &Message, shared: bool, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let (mono, muted) = (theme.mono_font_family.clone(), theme.muted_foreground);
        let key = message.id;
        // 每次重绘都会走到这里，收起的消息只借用原文，不复制
        let (mark, color, name, text): (_, _, _, Cow<str>) = match &message.event {
            Event::Open => ("·", muted, "", t("已连接").to_string().into()),
            Event::Closed(why) if why.is_empty() => ("·", muted, "", t("连接已断开").to_string().into()),
            Event::Closed(why) => ("·", theme.red, "", tr(why).into()),
            Event::In(name, text) => ("↓", theme.green, name.as_str(), text.as_str().into()),
            Event::Out(text) => ("↑", theme.link, "", text.as_str().into()),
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
            .flex_shrink_0()
            .child(div().w(px(14.)).text_color(color).child(mark))
            .when(!name.is_empty(), |e| e.child(div().text_color(theme.magenta).child(name.to_string())))
            .child(div().flex_1().min_w_0().truncate().when(note, |e| e.text_color(color)).child(short))
            .child(div().text_color(muted).child(message.at.clone()));
        if note {
            return line.into_any_element();
        }
        if shared {
            return line.role(Role::Button).cursor_pointer()
                .when(message.open, |e| e.bg(theme.primary.opacity(0.12)))
                .hover(|e| e.bg(theme.accent))
                .on_click(cx.listener(move |this, _, window, cx| {
                    let Some(stream) = this.current.and_then(|id| this.streams.get_mut(&id)) else { return };
                    for item in stream.messages.iter_mut().filter(|m| m.open && m.id != key) {
                        item.open = false;
                        item.big = [None, None];
                    }
                    this.edit_message(key, |m| m.open = true, window, cx);
                })).into_any_element();
        }
        let line = line
            .role(Role::Button)
            .cursor_pointer()
            .hover(|e| e.bg(theme.accent))
            .child(Icon::new(if message.open { IconName::ChevronDown } else { IconName::ChevronRight }).size_3().text_color(muted))
            .on_click(cx.listener(move |this, _, window, cx| this.edit_message(key, |m| m.open = !m.open, window, cx)));
        if !message.open {
            return line.into_any_element();
        }
        v_flex().child(line).child(self.message_detail(message, false, cx)).into_any_element()
    }

    fn message_detail(&self, message: &Message, shared: bool, cx: &mut Context<Self>) -> AnyElement {
        let (Event::In(_, text) | Event::Out(text)) = &message.event else { return div().into_any_element() };
        let key = message.id;
        let theme = cx.theme();
        let font = self.code_font(cx);
        let (json, content) = match &message.big[message.raw as usize] {
            Some(big) => {
                let view = match big {
                    Big::Editor(state) => Editor::new(state).font(font).appearance(false).readonly(true).h_full().aria_label(t("消息")).into_any_element(),
                    Big::Lines(lines) => lines.view(font, t("消息"), cx).into_any_element(),
                };
                (message.json, div().id(("message-body", key)).when(shared, |e| e.flex_1().min_h_0()).when(!shared, |e| e.h(px(480.))).child(view).into_any_element())
            }
            None => {
                let value = serde_json::from_str::<Value>(text).ok().filter(|v| v.is_object() || v.is_array());
                let body = match &value {
                    Some(value) if !message.raw => serde_json::to_string_pretty(value).unwrap_or_default(),
                    _ => text.clone(),
                };
                let styles = if value.is_some() { json_colors(&body, theme) } else { vec![] };
                let view = div().px_2().font(font).text_size(px(self.settings.code.size)).child(StyledText::new(body).with_highlights(styles));
                (value.is_some(), view.into_any_element())
            }
        };
        v_flex()
            .when(shared, |e| e.size_full().min_h_0())
            .bg(cx.theme().muted)
            .border_b_1()
            .border_color(cx.theme().border)
            .p_2()
            .gap_2()
            .child(
                h_flex()
                    .justify_between().flex_shrink_0().gap_2()
                    .when(shared, |e| e.child(div().font_family(theme.mono_font_family.clone()).child(message.at.clone())))
                    .when(json, |e| {
                        e.child(segments(("message-view", key), message.raw as usize, [t("格式化"), t("原文")], cx).small().on_click(cx.listener(move |this, ix: &usize, window, cx| {
                            let raw = *ix == 1;
                            this.edit_message(key, |m| m.raw = raw, window, cx);
                        })))
                    })
                    .child(Button::new(("copy-message", key)).ghost().small().label(if self.did_copy("message", key) { t("已复制") } else { t("复制") })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let Some(item) = this.current.and_then(|id| this.streams.get(&id)).and_then(|s| s.messages.iter().find(|m| m.id == key)) else { return };
                            if let Event::In(_, text) | Event::Out(text) = &item.event {
                                this.copy_inline("message", key, text.clone(), cx);
                            }
                        }))),
            )
            .child(content).into_any_element()
    }

    fn edit_message(&mut self, key: usize, change: impl FnOnce(&mut Message), window: &mut Window, cx: &mut Context<Self>) {
        cx.notify();
        let Some(stream) = self.current.and_then(|id| self.streams.get_mut(&id)) else { return };
        let shared = stream.raw.is_some();
        let Some(message) = stream.messages.iter_mut().find(|m| m.id == key) else { return };
        change(message);
        if !message.open {
            message.big = [None, None];
            return;
        }
        let (Event::In(_, source) | Event::Out(source)) = &message.event else { return };
        let slot = &mut message.big[message.raw as usize];
        if (!shared && source.len() <= INLINE) || slot.is_some() {
            return;
        }
        // 两种样子各整理一次，来回切换时直接用
        message.json = source.trim_start().starts_with(['{', '[']) && serde_json::from_str::<serde::de::IgnoredAny>(source).is_ok();
        let mut out = vec![];
        if message.raw || !message.json || lines::pretty(source.as_bytes(), &mut out).is_err() {
            out = source.clone().into_bytes();
        }
        *slot = match text(out.into()) {
            Ready::Text(value) => {
                let language = if message.json { "json" } else { "text" };
                Some(Big::Editor(cx.new(|cx| EditorState::new(window, cx).language(language).line_number(true).folding(true).indent_guides(false).soft_wrap(true).default_value(value))))
            }
            Ready::Lines(index) => Some(Big::Lines(Lines::new(index))),
            _ => None,
        };
    }
}

/// 消息和设置预览使用与 JSON 编辑器相同的语法颜色。
pub fn json_colors(text: &str, theme: &gpui_kit::component::theme::Theme) -> Vec<(std::ops::Range<usize>, HighlightStyle)> {
    let syntax = &theme.highlight_theme.style.syntax;
    let bytes = text.as_bytes();
    let mut out = vec![];
    let mut i = 0;
    let style = |name| syntax.style(name).unwrap_or_default();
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
                out.push((start..i, style(if key { "property" } else { "string" })));
            }
            b'-' | b'0'..=b'9' => {
                while i < bytes.len() && matches!(bytes[i], b'-' | b'+' | b'.' | b'e' | b'E' | b'0'..=b'9') {
                    i += 1;
                }
                out.push((start..i, style("number")));
            }
            b'a'..=b'z' => {
                while i < bytes.len() && bytes[i].is_ascii_lowercase() {
                    i += 1;
                }
                out.push((start..i, style(if &text[start..i] == "null" { "constant.builtin" } else { "boolean" })));
            }
            b'{' | b'}' | b'[' | b']' | b':' | b',' => {
                i += 1;
                out.push((start..i, style("punctuation")));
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

fn pair_row(ix: usize, name: String, value: String, cx: &App) -> Div {
    row(cx)
        .child(div().w(px(160.)).flex_shrink_0().text_color(cx.theme().muted_foreground).child(selectable(("name", ix), name)))
        .child(div().flex_1().min_w_0().child(selectable(("value", ix), value)))
}

/// 可以用鼠标选中、按快捷键复制的文字；跨行选中时按画出来的先后排列。
fn selectable(id: impl Into<ElementId>, text: impl Into<SharedString>) -> Div {
    div().cursor_text().child(SelectableText::new(id, text).in_paint_order())
}

fn list(id: &'static str, rows: impl Iterator<Item = Div>, cx: &App) -> impl IntoElement {
    // 点内容时接过焦点，不然焦点留在标签上，按复制快捷键会给标签画出焦点框
    v_flex().id(id).focusable().size_full().overflow_y_scroll().font_family(cx.theme().mono_font_family.clone()).children(rows.collect::<Vec<_>>())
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
    }
}
