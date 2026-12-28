//! Append-only SSE capture. Keep one sparse index while the stream is open.
use crate::lines::{STRIDE, WIDTH, row_end};
use gpui_kit::{
    base::SelectableText,
    component::{scroll::{ScrollableElement as _, ScrollbarAxis}, *},
    *,
};
use std::{
    cell::Cell,
    fs::File,
    io::{self, Read, Seek, SeekFrom, Write},
    ops::Range,
    sync::{Arc, Mutex, PoisonError},
};

const IN_MEMORY: usize = 2 * 1024 * 1024;

#[derive(Clone, Default)]
pub struct RawSse(Arc<Mutex<Capture>>);

#[derive(Default)]
struct Capture {
    source: Snapshot,
    // Byte position and number of preceding newlines at each stride.
    marks: Vec<(usize, usize)>,
    complete: usize,
    newlines: usize,
    pending: Vec<u8>,
    widest: (usize, usize),
}

/// A snapshot keeps the file alive but never reads past the length at click time.
#[derive(Clone, Default)]
pub struct Snapshot {
    len: usize,
    memory: Vec<u8>,
    file: Option<Arc<Mutex<File>>>,
}

impl Snapshot {
    fn append(&mut self, bytes: &[u8]) -> io::Result<()> {
        let end = self.len.checked_add(bytes.len()).ok_or_else(|| io::Error::other("SSE size overflow"))?;
        if let Some(file) = &self.file {
            let mut file = file.lock().unwrap_or_else(PoisonError::into_inner);
            file.seek(SeekFrom::Start(self.len as u64))?;
            file.write_all(bytes)?;
        } else if end > IN_MEMORY {
            // Retain the in-memory copy if creating or writing the file fails.
            let mut file = tempfile::tempfile()?;
            file.write_all(&self.memory)?;
            file.write_all(bytes)?;
            self.file = Some(Arc::new(Mutex::new(file)));
            self.memory = Vec::new();
        } else {
            self.memory.extend_from_slice(bytes);
        }
        self.len = end;
        Ok(())
    }

    fn read(&self, range: Range<usize>) -> io::Result<Vec<u8>> {
        let Some(file) = &self.file else { return Ok(self.memory[range].to_vec()) };
        let mut bytes = vec![0; range.len()];
        let mut file = file.lock().unwrap_or_else(PoisonError::into_inner);
        file.seek(SeekFrom::Start(range.start as u64))?;
        file.read_exact(&mut bytes)?;
        Ok(bytes)
    }

    pub fn write_to(&self, mut out: impl Write) -> io::Result<()> {
        // Release the shared file cursor between blocks so export never holds up a whole stream.
        const BLOCK: usize = 128 * 1024;
        for at in (0..self.len).step_by(BLOCK) {
            out.write_all(&self.read(at..self.len.min(at.saturating_add(BLOCK)))?)?;
        }
        Ok(())
    }

    pub fn text(self) -> io::Result<String> {
        let mut bytes = Vec::new();
        bytes.try_reserve_exact(self.len).map_err(io::Error::other)?;
        self.write_to(&mut bytes)?;
        Ok(String::from_utf8(bytes).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned()))
    }
}

impl Capture {
    fn rows(&self) -> usize {
        self.complete + usize::from(!self.pending.is_empty())
    }

    fn append(&mut self, bytes: &[u8]) -> io::Result<()> {
        let base = self.source.len - self.pending.len();
        self.source.append(bytes)?;
        // Revisit only the unfinished row, including any split UTF-8 sequence.
        self.pending.extend_from_slice(bytes);
        let mut at = 0;
        while at < self.pending.len() {
            if self.complete.is_multiple_of(STRIDE) && self.marks.len() == self.complete / STRIDE {
                self.marks.push((base + at, self.newlines));
            }
            let (end, next) = row_end(&self.pending, at);
            if end - at > self.widest.0 {
                self.widest = (end - at, self.complete);
            }
            if end == self.pending.len() { break }
            self.newlines += usize::from(next > end);
            self.complete += 1;
            at = next;
        }
        self.pending.drain(..at);
        Ok(())
    }

    fn visible(&self, range: Range<usize>) -> io::Result<Vec<(Option<usize>, String)>> {
        let block = range.start / STRIDE;
        let Some(&(start, mut line)) = self.marks.get(block) else { return Ok(vec![]) };
        let first = block * STRIDE;
        let limit = range.end.min(self.rows());
        if range.start >= limit { return Ok(vec![]) }
        let from = start.saturating_sub(1);
        let to = self.source.len.min(start.saturating_add((limit - first) * (WIDTH + 1)));
        let bytes = self.source.read(from..to)?;
        let mut at = start - from;
        let mut result = vec![];
        for row in first..limit {
            let (end, next) = row_end(&bytes, at);
            if row >= range.start {
                let number = (at == 0 || bytes[at - 1] == b'\n').then_some(line + 1);
                let text = String::from_utf8_lossy(&bytes[at..end]).trim_end_matches('\r').replace('\t', "    ");
                result.push((number, text));
            }
            line += usize::from(next > end);
            at = next;
        }
        Ok(result)
    }
}

impl RawSse {
    fn lock(&self) -> std::sync::MutexGuard<'_, Capture> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn append(&self, bytes: &[u8]) -> io::Result<()> {
        for chunk in bytes.chunks(32 * 1024) {
            self.lock().append(chunk)?;
        }
        Ok(())
    }

    pub fn snapshot(&self) -> Snapshot {
        self.lock().source.clone()
    }

    pub fn clear(&self) {
        *self.lock() = Capture::default();
    }
}

pub struct View {
    scroll: UniformListScrollHandle,
    shown: Cell<usize>,
}

impl View {
    pub fn new() -> Self {
        Self { scroll: UniformListScrollHandle::new(), shown: Cell::new(0) }
    }

    pub fn render(&self, raw: &RawSse, font: Font, cx: &App) -> impl IntoElement + use<> {
        let (rows, lines, widest) = {
            let capture = raw.lock();
            (capture.rows(), capture.newlines + 1, capture.widest.1)
        };
        let previous = self.shown.replace(rows);
        if rows > previous {
            let near_bottom = {
                let state = self.scroll.0.borrow();
                let handle = &state.base_handle;
                (handle.max_offset().y + handle.offset().y).abs() < px(2.)
            };
            if previous == 0 || near_bottom {
                self.scroll.scroll_to_item(rows - 1, ScrollStrategy::Bottom);
            }
        }
        let raw = raw.clone();
        let muted = cx.theme().muted_foreground;
        let gutter = px(lines.to_string().len().max(3) as f32 * 8.);
        let list = uniform_list("sse-lines", rows, move |range, _, _| {
            let first = range.start;
            let visible = raw.lock().visible(range).unwrap_or_else(|e| vec![(None, e.to_string())]);
            visible.into_iter().enumerate().map(|(ix, (number, text))| {
                let number = div().w(gutter).flex_shrink_0().text_right().text_color(muted.opacity(0.65)).children(number.map(|n| n.to_string()));
                h_flex().px_3().gap_4().whitespace_nowrap().child(number)
                    .child(div().flex_shrink_0().cursor_text().child(SelectableText::new(("sse-line", first + ix), text).in_paint_order()))
            }).collect()
        })
        .with_width_from_item((rows != 0).then_some(widest))
        .with_horizontal_sizing_behavior(ListHorizontalSizingBehavior::Unconstrained)
        .track_scroll(&self.scroll)
        .size_full();
        div().id("sse-raw").focusable().relative().size_full().font(font).text_size(cx.theme().mono_font_size)
            .line_height(relative(1.5)).child(list).scrollbar(&self.scroll, ScrollbarAxis::Both)
    }
}
