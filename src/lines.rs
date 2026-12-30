//! 很长的文本：先在后台找出每一行的位置，界面只画看得见的几十行。

use crate::body::Content;
use gpui_kit::{
    component::{
        scroll::{ScrollableElement as _, ScrollbarAxis},
        *,
    },
    *,
};
use std::{
    io::{self, Write},
    ops::Range,
    rc::Rc,
};

/// 一行最多这么多字节，更长的接着排到下一行。
pub(crate) const WIDTH: usize = 400;
/// 每隔这么多行记一个位置，中间的现找，几百万行也只占很少内存。
pub(crate) const STRIDE: usize = 64;

/// 可以在后台算好的部分。
pub struct Index {
    text: Content,
    /// 每 `STRIDE` 行的开头位置和行号。
    marks: Vec<(u32, u32)>,
    rows: usize,
    lines: u32,
    /// 最宽的一行，用来确定横向能滚多远。
    widest: usize,
}

/// 从 `at` 开始的一行在哪里结束，以及下一行从哪里开始。
pub(crate) fn row_end(text: &[u8], at: usize) -> (usize, usize) {
    let rest = &text[at..text.len().min(at + WIDTH + 1)];
    if let Some(n) = rest.iter().position(|b| *b == b'\n') {
        return (at + n, at + n + 1);
    }
    if rest.len() <= WIDTH {
        return (text.len(), text.len());
    }
    // 不把一个字符切成两半
    let cut = (at + WIDTH - 3..=at + WIDTH).rev().find(|i| text[*i] & 0xC0 != 0x80).unwrap_or(at + WIDTH);
    (cut, cut)
}

impl Index {
    pub fn new(text: Content) -> Self {
        let mut index = Self { text: Content::default(), marks: vec![], rows: 0, lines: 1, widest: 0 };
        let (mut at, mut width) = (0, 0);
        while at < text.len() {
            if index.rows.is_multiple_of(STRIDE) {
                index.marks.push((at as u32, index.lines));
            }
            let (end, next) = row_end(&text, at);
            // 汉字等占两格
            let columns: usize = text[at..end].iter().map(|b| (b & 0xC0 != 0x80) as usize + (*b >= 0xE0) as usize).sum();
            if columns > width {
                (width, index.widest) = (columns, index.rows);
            }
            index.lines += (next > end) as u32;
            index.rows += 1;
            at = next;
        }
        index.text = text;
        index
    }

    /// 每一行的行号，和内容在原文里的位置；接着上一行排的没有行号。
    fn rows(&self, range: Range<usize>) -> Vec<(Option<u32>, Range<usize>)> {
        let Some(&(at, mut line)) = self.marks.get(range.start / STRIDE) else { return vec![] };
        let (mut at, mut out) = (at as usize, vec![]);
        for row in range.start / STRIDE * STRIDE..range.end.min(self.rows) {
            let (end, next) = row_end(&self.text, at);
            if row >= range.start {
                let first = at == 0 || self.text[at - 1] == b'\n';
                out.push((first.then_some(line), at..end));
            }
            line += (next > end) as u32;
            at = next;
        }
        out
    }
}

impl Index {
    /// 显示出来的样子。
    fn shown(&self, range: Range<usize>) -> String {
        String::from_utf8_lossy(&self.text[range]).trim_end_matches('\r').replace('\t', "    ")
    }

    /// 这个位置在第几行。
    fn row_of(&self, at: usize) -> usize {
        let mark = self.marks.partition_point(|(start, _)| *start as usize <= at).saturating_sub(1);
        let mut row = mark * STRIDE;
        let mut next = self.marks.get(mark).map_or(0, |(start, _)| *start as usize);
        while next < self.text.len() {
            next = row_end(&self.text, next).1;
            if at < next {
                break;
            }
            row += 1;
        }
        row
    }
}

/// 搜到的位置，按先后排好。
pub type Spots = Vec<(u32, u32)>;
/// 最多记这么多处。
pub const MOST: usize = 100_000;

/// 不区分大小写地找出所有位置；内容很大时要放在后台做。
pub fn search(text: &[u8], query: &str) -> Spots {
    let Ok(pattern) = regex::bytes::RegexBuilder::new(&regex::escape(query)).case_insensitive(true).build() else { return vec![] };
    pattern.find_iter(text).take(MOST).map(|m| (m.start() as u32, m.end() as u32)).collect()
}

pub struct Lines {
    index: Rc<Index>,
    scroll: UniformListScrollHandle,
    spots: Rc<Spots>,
    /// 正停在第几处。
    pub now: usize,
}

impl Lines {
    pub fn new(index: Index) -> Self {
        Self { index: Rc::new(index), scroll: UniformListScrollHandle::new(), spots: Rc::default(), now: 0 }
    }

    /// 标出搜到的位置，并滚到看得见的第一处。
    pub fn mark(&mut self, spots: Spots) {
        self.spots = Rc::new(spots);
        self.go(0);
    }

    pub fn found(&self) -> usize {
        self.spots.len()
    }

    /// 滚到第几处。
    pub fn go(&mut self, now: usize) {
        self.now = now;
        if let Some((start, _)) = self.spots.get(now) {
            self.scroll.scroll_to_item(self.index.row_of(*start as usize), ScrollStrategy::Center);
        }
    }

    pub fn text(&self) -> &Content {
        &self.index.text
    }

    pub fn view(&self, font: Font, label: SharedString, cx: &App) -> impl IntoElement {
        let (index, muted) = (self.index.clone(), cx.theme().muted_foreground);
        let (spots, now, tone) = (self.spots.clone(), self.now, cx.theme().yellow);
        let gutter = px(self.index.lines.to_string().len().max(3) as f32 * 8.);
        let list = uniform_list("lines", self.index.rows, move |range, _, _| {
            let row = |(line, range): (Option<u32>, Range<usize>)| {
                let text = index.shown(range.clone());
                // 原文里的位置换算成显示出来的位置；跨行的只标这一行里的部分
                let first = spots.partition_point(|(_, end)| *end as usize <= range.start);
                let marks = spots[first..].iter().enumerate().take_while(|(_, (start, _))| (*start as usize) < range.end).filter_map(|(at, (start, end))| {
                    let place = |at: usize| index.shown(range.start..at.clamp(range.start, range.end)).len().min(text.len());
                    let (from, to) = (place(*start as usize), place(*end as usize));
                    let style = HighlightStyle { background_color: Some(tone.opacity(if first + at == now { 0.55 } else { 0.22 })), ..Default::default() };
                    (from < to && text.is_char_boundary(from) && text.is_char_boundary(to)).then_some((from..to, style))
                });
                let marks: Vec<_> = marks.collect();
                let text = StyledText::new(text.clone()).with_highlights(marks);
                let number = div().w(gutter).flex_shrink_0().text_right().text_color(muted.opacity(0.65)).children(line.map(|n| n.to_string()));
                h_flex().px_3().gap_4().whitespace_nowrap().child(number).child(div().flex_shrink_0().child(text))
            };
            index.rows(range).into_iter().map(row).collect()
        })
        .with_width_from_item(Some(self.index.widest))
        .with_horizontal_sizing_behavior(ListHorizontalSizingBehavior::Unconstrained)
        .track_scroll(&self.scroll)
        .size_full();
        div().id("long-text").role(Role::Group).aria_label(label).relative().size_full().font(font).text_size(cx.theme().mono_font_size).line_height(relative(1.5)).child(list).scrollbar(&self.scroll, ScrollbarAxis::Both)
    }
}

/// 取出 `$.data[0].id` 这样的路径指向的内容，`*` 表示每一项。直接在原文里找，不建语法树，数字保持原样。
/// 找不到返回空；用了 `*` 时，找到的合成一个数组。
pub fn pick(json: &[u8], path: &str) -> Option<(Vec<u8>, usize)> {
    let parts: Vec<&str> = path.trim().strip_prefix('$')?.split(['.', '[', ']']).map(|p| p.trim_matches(['"', '\''])).filter(|p| !p.is_empty()).collect();
    let mut found = vec![];
    descend(json, 0, &parts, &mut found);
    if !parts.contains(&"*") {
        return found.into_iter().next().map(|range| (json[range].to_vec(), 1));
    }
    if found.is_empty() {
        return None;
    }
    let count = found.len();
    Some(([b"[".as_slice(), &found.into_iter().map(|range| &json[range]).collect::<Vec<_>>().join(&b','), b"]"].concat(), count))
}

fn blank(json: &[u8], at: usize) -> usize {
    at + json[at..].iter().take_while(|b| b.is_ascii_whitespace()).count()
}

/// 从 `at` 开始的一个值在哪里结束。
fn value_end(json: &[u8], mut at: usize) -> usize {
    let mut depth = 0usize;
    while let Some(&byte) = json.get(at) {
        at += 1;
        match byte {
            b'"' => {
                while json.get(at).is_some_and(|b| *b != b'"') {
                    at += 1 + (json[at] == b'\\') as usize;
                }
                at = (at + 1).min(json.len());
            }
            b'{' | b'[' => {
                depth += 1;
                continue;
            }
            b'}' | b']' => depth = depth.saturating_sub(1),
            b',' | b':' => continue,
            b if b.is_ascii_whitespace() => continue,
            _ => at += json[at..].iter().take_while(|b| !matches!(b, b',' | b'}' | b']') && !b.is_ascii_whitespace()).count(),
        }
        if depth == 0 {
            break;
        }
    }
    at
}

/// 顺着路径往下找，把找到的值的位置放进 `out`，返回这个值的结尾。
fn descend(json: &[u8], at: usize, parts: &[&str], out: &mut Vec<Range<usize>>) -> usize {
    let start = blank(json, at);
    let Some((part, rest)) = parts.split_first() else {
        let end = value_end(json, start);
        out.push(start..end);
        return end;
    };
    let (object, close) = match json.get(start) {
        Some(b'{') => (true, b'}'),
        Some(b'[') => (false, b']'),
        _ => return value_end(json, start),
    };
    let mut at = blank(json, start + 1);
    for ix in 0usize.. {
        match json.get(at) {
            Some(b) if *b != close => {}
            _ => break,
        }
        let hit = if object {
            let end = value_end(json, at);
            let key = &json[at..end];
            // 冒号
            at = blank(json, end) + 1;
            *part == "*" || key.get(1..key.len() - 1) == Some(part.as_bytes()) || key.contains(&b'\\') && serde_json::from_slice::<String>(key).is_ok_and(|k| k == *part)
        } else {
            *part == "*" || part.parse() == Ok(ix)
        };
        at = if hit { descend(json, at, rest, out) } else { value_end(json, blank(json, at)) };
        at = blank(json, at);
        if json.get(at) == Some(&b',') {
            at = blank(json, at + 1);
        }
    }
    (at + 1).min(json.len())
}

/// 重新排版 JSON，写到 `out`。逐字节处理，不建语法树，数字保持原样；`json` 要先确认过是有效的。
pub fn pretty(json: &[u8], out: &mut impl Write) -> io::Result<()> {
    fn line(depth: usize, out: &mut impl Write) -> io::Result<()> {
        // 嵌套特别深时不再继续缩进，免得空格比内容还多
        write!(out, "\n{:1$}", "", depth.min(60) * 2)
    }
    let (mut depth, mut at) = (0usize, 0);
    while let Some(&byte) = json.get(at) {
        let start = at;
        at += 1;
        match byte {
            b'"' => {
                let mut escaped = false;
                while json.get(at).is_some_and(|b| *b != b'"') {
                    let slash = json[at] == b'\\';
                    escaped |= slash;
                    at += 1 + slash as usize;
                }
                at = (at + 1).min(json.len());
                let raw = &json[start..at];
                // \u4e2d 这样的转义还原成文字
                match escaped.then(|| serde_json::from_slice::<String>(raw).ok()).flatten() {
                    Some(text) => serde_json::to_writer(&mut *out, &text)?,
                    None => out.write_all(raw)?,
                }
            }
            b'{' | b'[' => {
                at += json[at..].iter().take_while(|b| b.is_ascii_whitespace()).count();
                out.write_all(&[byte])?;
                if let Some(close @ (b'}' | b']')) = json.get(at) {
                    out.write_all(&[*close])?;
                    at += 1;
                } else {
                    depth += 1;
                    line(depth, out)?;
                }
            }
            b'}' | b']' => {
                depth = depth.saturating_sub(1);
                line(depth, out)?;
                out.write_all(&[byte])?;
            }
            b',' => {
                out.write_all(b",")?;
                line(depth, out)?;
            }
            b':' => out.write_all(b": ")?,
            b if b.is_ascii_whitespace() => {}
            _ => {
                at += json[at..].iter().take_while(|b| !matches!(b, b',' | b'}' | b']') && !b.is_ascii_whitespace()).count();
                out.write_all(&json[start..at])?;
            }
        }
    }
    Ok(())
}
