//! 输入时联想变量、内置函数和常用请求头，并把已经写好的 `{{名称}}` 标出来，鼠标放上去能看到内容。

use crate::{
    app::Roundtrip,
    funcs,
    i18n::{t, tf, tr},
    model::{self, Protocol, Vars, is_ref, is_secret},
};
use gpui_kit::{
    component::{
        input::{CompletionProvider, HoverProvider, InlineToken, InlineTokenContext, Input, InputContent, InputState, InputToken, Rope, RopeExt as _, TextDecoration},
        list::{ListDelegate, ListItem, ListState},
        tooltip::Tooltip,
        *,
    },
    prelude::FluentBuilder as _,
    *,
};
use lsp_types::{CompletionContext, CompletionItem, CompletionResponse, CompletionTextEdit, Hover, HoverContents, MarkedString, TextEdit};
use std::{ops::Range, rc::Rc};

// ---- 已经写好的 {{名称}} ----

/// 文字里每一处 `{{名称}}` 的位置和名称。
fn refs(text: &str) -> Vec<(Range<usize>, &str)> {
    let mut out = vec![];
    let mut from = 0;
    while let Some(start) = text[from..].find("{{").map(|i| i + from) {
        let Some(end) = text[start..].find("}}").map(|i| i + start + 2) else { break };
        let name = text[start + 2..end - 2].trim();
        if is_ref(name) {
            out.push((start..end, name));
        }
        from = end;
    }
    out
}

/// 单行输入框里的每一处引用显示成一个标签；光标正停在中间的先不算，还在改。带参数的函数不做成标签，做了就改不了参数。
pub fn tokens(text: &str, cursor: usize) -> InputContent {
    let mut content = InputContent::new(text);
    for (range, name) in refs(text) {
        if name.contains('(') || (range.start < cursor && cursor < range.end) {
            continue;
        }
        let token = InlineToken::new(name.to_string(), text[range.clone()].to_string()).with_label(name.to_string());
        if let Ok(next) = content.clone().with_token(range, token) {
            content = next;
        }
    }
    content
}

/// 输入框的内容变了，重新标一遍。
pub fn mark(state: &Entity<InputState>, cx: &mut App) {
    state.update(cx, |s, cx| {
        let content = tokens(&s.value(), s.cursor());
        // 密码框和输入法还没打完字的时候标不了，下次再说
        s.set_tokens(content, cx).ok();
    });
}

/// 编辑器里没有标签，用底色标出来。
pub fn decorations(text: &str, vars: &Vars, cx: &App) -> Vec<TextDecoration> {
    refs(text)
        .into_iter()
        .map(|(range, name)| {
            let color = tone(name, vars, cx);
            TextDecoration::new(range, HighlightStyle { color: Some(color), background_color: Some(color.opacity(0.14)), ..Default::default() })
        })
        .collect()
}

/// 现在没有值的用红色。
fn tone(name: &str, vars: &Vars, cx: &App) -> Hsla {
    let known = vars.get(name).map_or_else(|| model::problem(&format!("{{{{{name}}}}}"), vars).is_none(), |value| !value.is_empty());
    if known { cx.theme().magenta } else { cx.theme().red }
}

/// 鼠标放上去看到的内容。
fn preview(name: &str, vars: &Vars) -> String {
    match vars.get(name) {
        Some(value) if !value.is_empty() => shown(name, value),
        None if funcs::exists(name) => {
            let about = funcs::LIST.iter().find(|(known, ..)| *known == name).map(|(_, about, _)| t(*about)).unwrap_or_default();
            match funcs::call(name) {
                Some(example) if !example.is_empty() => tf("{}，例如 {}", &[&about, &example]),
                _ => about.to_string(),
            }
        }
        None if name.contains('(') => {
            let (text, used) = (format!("{{{{{name}}}}}"), model::names(name));
            match model::problem(&text, vars) {
                Some(problem) => tr(&problem),
                None if used.contains(&"request.body") => t("发送时再算").to_string(),
                None if used.iter().any(|name| is_secret(name)) => shown("secret", "_"),
                None => shown("", &model::expand(&text, vars)),
            }
        }
        _ => tf("变量 {} 在当前环境里没有值", &[name]),
    }
}

/// 变量的值，密钥不显示，太长的截断。
fn shown(name: &str, value: &str) -> String {
    if is_secret(name) {
        return "••••••".into();
    }
    let mut out: String = value.chars().take(200).collect();
    if out.len() < value.len() {
        out.push('…');
    }
    out
}

/// 给输入框里的标签换上颜色，鼠标放上去显示内容。
pub fn marked(input: Input, vars: &Rc<Vars>) -> Input {
    let vars = vars.clone();
    input.token(move |token, _, cx| chip(token, &vars, cx))
}

fn chip(token: &InlineTokenContext, vars: &Rc<Vars>, cx: &App) -> AnyElement {
    let (name, vars) = (token.token().label().clone(), vars.clone());
    let color = tone(&name, &vars, cx);
    let label = InputToken::new(token).text_color(color).when(!token.is_selected(), |e| e.bg(color.opacity(0.12)).border_color(color.opacity(0.4)));
    div().id("chip").child(label).tooltip(move |window, cx| Tooltip::new(preview(&name, &vars)).max_w(px(420.)).build(window, cx)).into_any_element()
}

// ---- 联想 ----

/// 光标前面正在输入的名字。
struct Spot {
    /// 选中一项后要换掉的部分，手写了大括号的连大括号一起换。
    range: Range<usize>,
    word: String,
    /// 前面已经写了 `{{`。
    braces: bool,
    /// 在这一行的双引号里面。
    quoted: bool,
    /// 在函数的括号里面，写名字就行，不用再加大括号。
    inside: bool,
}

fn spot(text: &str, at: usize) -> Option<Spot> {
    let (before, after) = (text.get(..at)?, text.get(at..)?);
    let part = |c: char| c.is_alphanumeric() || "_-.".contains(c);
    let head = before.trim_end_matches(part);
    let word = &before[head.len()..];
    // 数字多半就是数字，不是变量名
    if word.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let open = head.trim_end_matches(' ');
    let braces = open.ends_with("{{");
    let start = if braces { open.len() - 2 } else { head.len() };
    let rest = after.trim_start_matches(part).trim_start_matches(' ');
    let end = if braces && rest.starts_with("}}") { text.len() - rest.len() + 2 } else { at };
    let quoted = before.rsplit('\n').next().unwrap_or_default().matches('"').count() % 2 == 1;
    let inside = before.rfind("{{").is_some_and(|at| !before[at..].contains("}}") && before[at..].contains('('));
    Some(Spot { range: start..end, word: word.into(), braces, quoted, inside })
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Variable,
    Function,
    /// 常用的请求头名称或值。
    Common,
}

struct Hint {
    kind: Kind,
    name: String,
    detail: String,
    /// 选中以后写进去的文字，和要换掉的部分。
    text: String,
    range: Range<usize>,
    /// 名字开头已经输入了几个字，显示时标出来。
    typed: usize,
}

/// 开头对得上的变量和函数。当前环境里没有值的变量不列。
fn offer(spot: &Spot, vars: &Vars) -> Vec<Hint> {
    let hint = |kind, name: &str, args: &str, detail| {
        let text = if args.is_empty() { name.to_string() } else { format!("{name}({args})") };
        let text = if spot.inside { text } else { format!("{{{{{text}}}}}") };
        Hint { kind, name: name.into(), detail, text, range: spot.range.clone(), typed: spot.word.chars().count() }
    };
    let vars = vars.iter().filter(|(_, value)| !value.is_empty()).map(|(name, value)| hint(Kind::Variable, name, "", shown(name, value)));
    let calls = funcs::LIST.iter().map(|(name, about, args)| hint(Kind::Function, name, args, t(*about).to_string()));
    vars.chain(calls).filter(|h| begins(&h.name, &spot.word)).collect()
}

/// 开头是不是 `word`，不分大小写。
fn begins(name: &str, word: &str) -> bool {
    name.to_lowercase().starts_with(&word.to_lowercase())
}

/// 请求体编辑器用的。
pub struct Completer {
    pub view: WeakEntity<Roundtrip>,
    /// 这个编辑器会用来写 GraphQL 查询；字段名后面常按回车，所以只在引号里联想。
    pub query: bool,
}

impl CompletionProvider for Completer {
    fn completions(&self, text: &Rope, offset: usize, _: CompletionContext, _: &mut Window, cx: &mut App) -> Task<Result<CompletionResponse>> {
        let Some(spot) = spot(&text.to_string(), offset) else { return Task::ready(Ok(CompletionResponse::Array(vec![]))) };
        let range = lsp_types::Range::new(text.offset_to_position(spot.range.start), text.offset_to_position(spot.range.end));
        let (view, query) = (self.view.clone(), self.query);
        cx.spawn(async move |cx| {
            let list = view.read_with(cx, |this, _| {
                let field = query && this.loaded == Protocol::Graphql && !spot.braces && !spot.quoted;
                if field { vec![] } else { offer(&spot, &this.vars()) }
            });
            let mut items: Vec<CompletionItem> = list
                .unwrap_or_default()
                .into_iter()
                .map(|hint| CompletionItem {
                    text_edit: Some(CompletionTextEdit::Edit(TextEdit { range, new_text: hint.text })),
                    // 决定名字开头有几个字标出来
                    filter_text: Some(spot.word.clone()),
                    label: hint.name,
                    detail: Some(format!("{}   {}", brief(&hint.detail), if hint.kind == Kind::Function { t("函数") } else { t("变量") })),
                    ..Default::default()
                })
                .collect();
            // 菜单按字节数最多的一项定宽，中文字节多却不一定最宽；给真正最宽的补几个空格，免得它换行
            let bytes = |item: &CompletionItem| item.label.len() + item.detail.as_ref().map_or(0, |d| d.len());
            let most = items.iter().map(bytes).max().unwrap_or_default();
            if let Some(widest) = items.iter_mut().max_by_key(|item| columns(&item.label) + item.detail.as_ref().map_or(0, |d| columns(d))) {
                let short = most - bytes(widest);
                widest.label.push_str(&" ".repeat(short + 2));
            }
            Ok(CompletionResponse::Array(items))
        })
    }

    /// 这里看不到前后文，要不要列由 `completions` 决定；没有可列的菜单会自己收起。
    fn is_completion_trigger(&self, _: usize, new_text: &str, _: &mut App) -> bool {
        new_text.len() <= 64 && !new_text.contains('\n')
    }
}

impl HoverProvider for Completer {
    fn hover(&self, text: &Rope, offset: usize, _: &mut Window, cx: &mut App) -> Task<Result<Option<Hover>>> {
        let source = text.to_string();
        let Some((range, name)) = refs(&source).into_iter().find(|(range, _)| range.contains(&offset)) else { return Task::ready(Ok(None)) };
        let range = lsp_types::Range::new(text.offset_to_position(range.start), text.offset_to_position(range.end));
        let (view, name) = (self.view.clone(), name.to_string());
        cx.spawn(async move |cx| {
            let about = view.read_with(cx, |this, _| preview(&name, &this.vars()))?;
            Ok(Some(Hover { contents: HoverContents::Scalar(MarkedString::String(code(&about))), range: Some(range) }))
        })
    }
}

/// 大概占几列，中文算两列。
fn columns(text: &str) -> usize {
    text.chars().map(|c| if c.is_ascii() { 1 } else { 2 }).sum()
}

/// 菜单里放得下的一行，最多 60 列；完整的内容选中以后放上鼠标看。
fn brief(text: &str) -> String {
    let mut out = String::new();
    let mut width = 0;
    for c in text.chars().map(|c| if c.is_control() { ' ' } else { c }) {
        width += if c.is_ascii() { 1 } else { 2 };
        if width > 60 {
            out.push('…');
            break;
        }
        out.push(c);
    }
    out
}

/// 编辑器的提示框按 Markdown 显示，包成代码才会原样显示。
fn code(text: &str) -> String {
    let text = text.replace(['\r', '\n'], " ");
    if text.contains('`') { text } else { format!("`{text}`") }
}

/// 常用的请求头：名称、说明和常用的值。
static HEADERS: &[(&str, &str, &[&str])] = &[
    ("Accept", "能接收的内容类型", &["application/json", "text/event-stream", "text/html", "text/plain", "application/xml", "*/*"]),
    ("Accept-Encoding", "能接收的压缩方式", &["gzip, deflate, br", "gzip", "identity"]),
    ("Accept-Language", "希望返回的语言", &["zh-CN,zh;q=0.9", "en-US,en;q=0.9"]),
    ("Authorization", "鉴权信息", &["Bearer ", "Basic "]),
    ("Cache-Control", "缓存方式", &["no-cache", "no-store", "max-age=0"]),
    ("Connection", "发完以后要不要保持连接", &["keep-alive", "close"]),
    (
        "Content-Type",
        "请求体的类型",
        &["application/json", "application/json; charset=utf-8", "application/x-www-form-urlencoded", "multipart/form-data", "application/xml", "text/plain", "text/html", "application/octet-stream"],
    ),
    ("Cookie", "随请求带上的 Cookie", &[]),
    ("Host", "目标主机名", &[]),
    ("Idempotency-Key", "防止重复提交的编号", &["{{uuid.v4}}"]),
    ("If-Match", "内容标识相同才处理", &[]),
    ("If-Modified-Since", "这个时间以后改过才返回", &[]),
    ("If-None-Match", "内容标识变了才返回", &[]),
    ("Origin", "请求来自哪个网站", &[]),
    ("Range", "只要其中一段内容", &["bytes=0-1023"]),
    ("Referer", "从哪个页面来", &[]),
    (
        "User-Agent",
        "客户端标识",
        &["Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140.0.0.0 Safari/537.36", "Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.0 Mobile/15E148 Safari/604.1", "curl/8.10.1"],
    ),
    ("X-API-Key", "接口密钥", &[]),
    ("X-CSRF-Token", "防跨站请求的令牌", &[]),
    ("X-Forwarded-For", "经过代理时，客户端原来的 IP", &["127.0.0.1"]),
    ("X-Real-IP", "客户端的真实 IP", &["127.0.0.1"]),
    ("X-Request-ID", "请求编号，方便查日志", &["{{uuid.v4}}"]),
    ("X-Requested-With", "标明是 AJAX 请求", &["XMLHttpRequest"]),
];

/// 常用的请求头名称。
pub fn names() -> Vec<&'static str> {
    HEADERS.iter().map(|(name, ..)| *name).collect()
}

/// 这个请求头常用的值。
pub fn values(name: &str) -> Vec<&'static str> {
    HEADERS.iter().find(|(known, ..)| known.eq_ignore_ascii_case(name.trim())).map(|(_, _, values)| values.to_vec()).unwrap_or_default()
}

/// 输入框是干什么用的。
pub enum Place {
    Text,
    Url,
    Secret,
    HeaderName,
    /// 请求头的值，常用的值由名称决定。
    HeaderValue(Entity<InputState>),
}

impl Place {
    /// 开头对得上的常用内容，以及是不是已经写完整了。
    fn common(&self, typed: &str, cx: &App) -> (Vec<Hint>, bool) {
        let word = typed.trim();
        let hint = |name: &str, detail: String| Hint { kind: Kind::Common, name: name.into(), detail, text: name.into(), range: 0..typed.len(), typed: word.chars().count() };
        let all: Vec<Hint> = match self {
            Self::HeaderName => HEADERS.iter().map(|(name, about, _)| hint(name, t(*about).to_string())).collect(),
            Self::HeaderValue(name) => values(&name.read(cx).value()).into_iter().map(|value| hint(value, if value.len() > 24 { value.into() } else { String::new() })).collect(),
            _ => vec![],
        };
        let exact = |h: &Hint| h.name.trim().eq_ignore_ascii_case(word);
        let done = all.iter().any(exact);
        (all.into_iter().filter(|h| !exact(h) && begins(&h.name, word)).collect(), done)
    }
}

/// 单行输入框用的。
pub struct Picks {
    input: Entity<InputState>,
    place: Place,
    view: WeakEntity<Roundtrip>,
    list: Vec<Hint>,
    selected: Option<IndexPath>,
}

pub fn picks(input: &Entity<InputState>, place: Place, window: &mut Window, cx: &mut Context<Roundtrip>) -> Entity<ListState<Picks>> {
    let picks = Picks { input: input.clone(), place, view: cx.weak_entity(), list: vec![], selected: None };
    cx.new(|cx| ListState::new(picks, window, cx))
}

impl ListDelegate for Picks {
    type Item = ListItem;

    fn perform_search(&mut self, _: &str, window: &mut Window, cx: &mut Context<ListState<Self>>) -> Task<()> {
        let input = self.input.read(cx);
        let (text, at) = (input.value(), input.cursor());
        let done;
        (self.list, done) = self.place.common(&text, cx);
        let spot = spot(&text, at);
        if let (Some(spot), Some(view)) = (&spot, self.view.upgrade()) {
            self.list.extend(offer(spot, &view.read(cx).vars()));
        }
        // 按回车直接用第一项。已经写完整的不选，免得被换成别的；地址写到一半按回车是要发送，密码看不见换成了什么，也不选
        let first = match (&self.place, &spot) {
            (_, Some(spot)) if spot.braces => true,
            (Place::Url, Some(spot)) => spot.range.start == 0,
            (Place::Secret, _) => false,
            _ => !done && !text.trim().is_empty(),
        };
        if first && !self.list.is_empty() {
            cx.defer_in(window, |list, window, cx| {
                list.set_selected_index(Some(IndexPath::default()), window, cx);
                cx.notify();
            });
        }
        Task::ready(())
    }

    fn items_count(&self, _: usize, _: &App) -> usize {
        self.list.len()
    }

    fn render_item(&mut self, ix: IndexPath, _: &mut Window, cx: &mut Context<ListState<Self>>) -> Option<ListItem> {
        let hint = self.list.get(ix.row)?;
        let theme = cx.theme();
        let (sign, color, kind) = match hint.kind {
            Kind::Variable => ("x", theme.magenta, Some(t("变量"))),
            Kind::Function => ("ƒ", theme.blue, Some(t("函数"))),
            Kind::Common => ("", theme.muted_foreground, None),
        };
        let typed = hint.name.char_indices().nth(hint.typed).map_or(hint.name.len(), |(at, _)| at);
        let underline = HighlightStyle { underline: Some(UnderlineStyle { thickness: px(1.), ..Default::default() }), ..Default::default() };
        let marks = if typed == 0 { vec![] } else { vec![(0..typed, underline)] };
        let mono = theme.mono_font_family.clone();
        let name = div().font_family(mono.clone()).child(StyledText::new(hint.name.clone()).with_highlights(marks));
        // 列表和输入框一样宽。地址和密钥的输入框够宽，内容跟在名称后面；表格里的放不下，选中时显示在旁边
        let wide = matches!(self.place, Place::Url | Place::Secret);
        let name = if wide { name.flex_shrink_0() } else { name.flex_1().min_w_0().truncate() };
        let aside = (!wide && self.selected == Some(ix) && !hint.detail.is_empty()).then(|| aside(hint.detail.clone()));
        let row = h_flex()
            .w_full()
            .gap_2()
            .when(kind.is_some(), |e| e.child(div().flex_shrink_0().italic().font_family(mono).text_color(color).child(sign)))
            .child(name)
            .when(wide, |e| e.child(div().flex_1().min_w_0().truncate().text_color(theme.muted_foreground).child(hint.detail.replace(['\r', '\n'], " "))))
            .children(kind.map(|kind| div().flex_shrink_0().italic().text_color(theme.muted_foreground).child(kind)))
            .children(aside);
        let item = ListItem::new(ix.row).child(row);
        if wide {
            return Some(item);
        }
        // 鼠标移到哪一项就选中哪一项，好看到它的内容
        Some(item.on_mouse_enter(cx.listener(move |list, _, window, cx| {
            if list.selected_index() != Some(ix) {
                list.set_selected_index(Some(ix), window, cx);
                cx.notify();
            }
        })))
    }

    fn set_selected_index(&mut self, ix: Option<IndexPath>, _: &mut Window, _: &mut Context<ListState<Self>>) {
        self.selected = ix;
    }

    fn confirm(&mut self, _: bool, window: &mut Window, cx: &mut Context<ListState<Self>>) {
        let Some(hint) = self.selected.and_then(|ix| self.list.get(ix.row)) else { return };
        let (range, mut text) = (hint.range.clone(), hint.text.clone());
        // 函数的参数留空，光标停在括号里接着写
        let caret = text.find('(').filter(|_| hint.kind == Kind::Function).map(|open| {
            let close = text.rfind(')').unwrap_or(text.len());
            text.replace_range(open + 1..close, "");
            range.start + open + 1
        });
        self.input.update(cx, |s, cx| {
            s.set_selections(vec![(range, false)], cx);
            s.replace(text, window, cx);
            if let Some(at) = caret {
                s.set_selections(vec![(at..at, false)], cx);
            }
        });
    }
}

/// 选中的那一项旁边的内容，宽度跟着内容走；右边放不下就放到左边。
fn aside(text: String) -> impl IntoElement {
    canvas(
        move |row, window, cx| {
            let theme = cx.theme();
            let panel = div()
                .max_w(px(360.))
                .px_2()
                .py_1()
                .bg(theme.popover)
                .text_color(theme.popover_foreground)
                .border_1()
                .border_color(theme.border)
                .rounded(theme.radius)
                .shadow_md()
                .child(text);
            // 让开列表自己的内边距
            let place = anchored().attach(row, Anchor::TopRight).anchor(Anchor::TopLeft).offset(point(px(22.), px(-4.))).snap_to_window_with_margin(px(8.));
            let mut panel = deferred(place.child(panel)).with_priority(200).into_any_element();
            panel.prepaint_as_root(row.origin, AvailableSpace::min_size(), window, cx);
            panel
        },
        |_, mut panel, window, cx| panel.paint(window, cx),
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}
