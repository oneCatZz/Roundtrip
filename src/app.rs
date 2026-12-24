//! 主界面：左侧接口目录，上方地址栏，左右两块请求 / 响应面板。

use crate::http::{self, Phase, Response};
use gpui_kit::{
    component::{
        button::{Button, ButtonVariants as _},
        checkbox::Checkbox,
        input::{Editor, EditorState, Input, InputEvent, InputState},
        list::ListItem,
        menu::DropdownMenu as _,
        resizable::resizable_panel,
        select::{Select, SelectEvent, SelectState},
        tab::{Tab, TabBar},
        theme::{Theme, ThemeMode, ThemeRegistry},
        tree::{TreeItem, TreeState, tree},
        *,
    },
    base::{ResizeHandleRenderer, h_resizable},
    prelude::FluentBuilder as _,
    *,
};
use std::{collections::HashMap, rc::Rc, sync::Arc, time::Duration};

actions!([SendRequest]);

const METHODS: [&str; 5] = ["GET", "POST", "PUT", "PATCH", "DELETE"];
/// 名称，以及是否只有深色
const SCHEMES: [(&str, bool); 8] = [
    ("石墨", false), ("松林", false), ("海港", false), ("陶土", false),
    ("梅子", false), ("系统蓝", false), ("极夜", true), ("柔灰", true),
];

/// 把一套配色装进深浅两个槽位；只有深色的配色不动浅色。
pub fn apply_scheme(name: &str, cx: &mut App) {
    let find = |mode: &str| ThemeRegistry::global(cx).themes().get(&SharedString::from(format!("{name} {mode}"))).cloned();
    let (light, dark) = (find("浅色"), find("深色"));
    let theme = Theme::global_mut(cx);
    if let Some(light) = light {
        theme.light_theme = light;
    }
    if let Some(dark) = dark {
        theme.dark_theme = dark;
    }
    let mode = theme.mode;
    Theme::change(mode, None, cx);
}

/// 保存在内存里的一个接口。
struct Endpoint {
    folder: &'static str,
    name: &'static str,
    method: usize,
    url: String,
    params: Vec<Pair>,
    headers: Vec<Pair>,
    body: String,
}

#[derive(Clone, Default)]
struct Pair {
    on: bool,
    name: String,
    value: String,
}

fn pairs(rows: &[(bool, &str, &str)]) -> Vec<Pair> {
    rows.iter().map(|(on, name, value)| Pair { on: *on, name: name.to_string(), value: value.to_string() }).collect()
}

fn endpoints() -> Vec<Endpoint> {
    let make = |folder, name, method, path: &str, params: &[_], body: &str| Endpoint {
        folder,
        name,
        method,
        url: format!("{{{{base}}}}{path}"),
        params: pairs(params),
        headers: if body.is_empty() { pairs(&[(true, "Accept", "application/json")]) } else { pairs(&[(true, "Content-Type", "application/json")]) },
        body: body.into(),
    };
    vec![
        make("订单", "订单列表", 0, "/orders", &[(true, "status", "brewing"), (true, "limit", "20"), (false, "table", "7")], ""),
        make("订单", "创建订单", 1, "/orders", &[], "{\n  \"table\": 7,\n  \"items\": [\n    { \"menuId\": 1, \"qty\": 2 },\n    { \"menuId\": 3, \"qty\": 1 }\n  ]\n}"),
        make("订单", "更新订单状态", 3, "/orders/ord_1042", &[], "{\n  \"status\": \"done\"\n}"),
        make("订单", "取消订单", 4, "/orders/ord_1042", &[], ""),
        make("菜单", "菜单列表", 0, "/menu", &[(true, "category", "coffee")], ""),
    ]
}

/// 表格里正在编辑的一行；`id` 稳定，删除其他行时不会串位。
struct Row {
    id: usize,
    on: bool,
    name: Entity<InputState>,
    value: Entity<InputState>,
}

#[derive(Clone, Copy, PartialEq)]
enum Rows {
    Params,
    Headers,
}

enum Exchange {
    Sending { _task: Task<()> },
    Done(Response),
    Failed(SharedString),
}

pub struct Roundtrip {
    base: String,
    tls: Arc<rustls::ClientConfig>,
    endpoints: Vec<Endpoint>,
    open: Vec<usize>,
    current: usize,
    tree: Entity<TreeState>,
    method: Entity<SelectState<Vec<&'static str>>>,
    url: Entity<InputState>,
    params: Vec<Row>,
    headers: Vec<Row>,
    next_row: usize,
    body: Entity<EditorState>,
    response: Entity<EditorState>,
    exchanges: HashMap<usize, Exchange>,
    request_tab: usize,
    response_tab: usize,
    sidebar: bool,
    scheme: &'static str,
    _subscriptions: Vec<Subscription>,
}

impl Roundtrip {
    pub fn new(base: String, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let endpoints = endpoints();
        let mut folders: Vec<TreeItem> = Vec::new();
        for (ix, endpoint) in endpoints.iter().enumerate() {
            let leaf = TreeItem::new(ix.to_string(), endpoint.name);
            match folders.last_mut() {
                Some(folder) if folder.label == endpoint.folder => folder.children.push(leaf),
                _ => folders.push(TreeItem::new(endpoint.folder, endpoint.folder).expanded(true).child(leaf)),
            }
        }
        let tree = cx.new(|cx| TreeState::new(cx).items(folders));
        let method = cx.new(|cx| SelectState::new(METHODS.to_vec(), Some(IndexPath::default()), window, cx));
        let url = cx.new(|cx| InputState::new(window, cx).placeholder("输入地址，例如 https://example.com/api"));
        let editor = |window: &mut Window, cx: &mut App| {
            cx.new(|cx| EditorState::new(window, cx).language("json").line_number(true).folding(true).soft_wrap(true))
        };
        let body = editor(window, cx);
        let response = editor(window, cx);

        let subscriptions = vec![
            cx.subscribe_in(&url, window, |this, _, event, window, cx| match event {
                InputEvent::PressEnter { .. } => this.send(window, cx),
                InputEvent::Change => cx.notify(),
                _ => {}
            }),
            cx.subscribe_in(&method, window, |_, _, _: &SelectEvent<Vec<&'static str>>, _, cx| cx.notify()),
        ];
        let mut this = Self {
            base,
            tls: http::tls_config(),
            endpoints,
            open: vec![0, 1],
            current: 0,
            tree,
            method,
            url,
            params: vec![],
            headers: vec![],
            next_row: 0,
            body,
            response,
            exchanges: HashMap::new(),
            request_tab: 0,
            response_tab: 0,
            sidebar: true,
            scheme: "石墨",
            _subscriptions: subscriptions,
        };
        this.load(window, cx);
        this
    }

    fn row(&mut self, pair: Pair, window: &mut Window, cx: &mut Context<Self>) -> Row {
        self.next_row += 1;
        let mut input = |text: String, hint: &'static str| {
            let state = cx.new(|cx| InputState::new(window, cx).placeholder(hint).default_value(text));
            // 参数一改，地址预览要跟着变；订阅跟随输入框一起释放
            cx.subscribe(&state, |_, _, event, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            })
            .detach();
            state
        };
        Row { id: self.next_row, on: pair.on, name: input(pair.name, "名称"), value: input(pair.value, "值") }
    }

    fn rows(&mut self, kind: Rows) -> &mut Vec<Row> {
        match kind {
            Rows::Params => &mut self.params,
            Rows::Headers => &mut self.headers,
        }
    }

    /// 把界面上的内容存回当前接口。
    fn store(&mut self, cx: &App) {
        let read = |rows: &[Row]| {
            rows.iter()
                .map(|r| Pair { on: r.on, name: r.name.read(cx).value().to_string(), value: r.value.read(cx).value().to_string() })
                .collect()
        };
        let endpoint = &mut self.endpoints[self.current];
        endpoint.method = self.method.read(cx).selected_index(cx).map_or(0, |ix| ix.row);
        endpoint.url = self.url.read(cx).value().to_string();
        endpoint.params = read(&self.params);
        endpoint.headers = read(&self.headers);
        endpoint.body = self.body.read(cx).value().to_string();
    }

    /// 把当前接口的内容放到界面上。
    fn load(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let endpoint = &self.endpoints[self.current];
        let (method, url, body) = (endpoint.method, endpoint.url.clone(), endpoint.body.clone());
        let (params, headers) = (endpoint.params.clone(), endpoint.headers.clone());
        self.method.update(cx, |s, cx| s.set_selected_index(Some(IndexPath::default().row(method)), window, cx));
        self.url.update(cx, |s, cx| s.set_value(url, window, cx));
        self.body.update(cx, |s, cx| s.set_value(body, window, cx));
        self.params = params.into_iter().map(|p| self.row(p, window, cx)).collect();
        self.headers = headers.into_iter().map(|p| self.row(p, window, cx)).collect();
        self.show_response(window, cx);
        // 目录的选中行跟着当前接口走
        let item = TreeItem::new(self.current.to_string(), self.endpoints[self.current].name);
        self.tree.update(cx, |tree, cx| tree.set_selected_item(Some(&item), cx));
        cx.notify();
    }

    fn select(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        if !self.open.contains(&ix) {
            self.open.push(ix);
        }
        if ix != self.current {
            self.store(cx);
            self.current = ix;
            self.load(window, cx);
        }
        cx.notify();
    }

    fn close(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.open.len() < 2 {
            return;
        }
        if let Some(at) = self.open.iter().position(|o| *o == ix) {
            self.open.remove(at);
            if ix == self.current {
                self.select(self.open[at.min(self.open.len() - 1)], window, cx);
            }
        }
        cx.notify();
    }

    /// 变量替换并拼上启用的参数，就是真正会请求的地址。
    fn resolved_url(&self, cx: &App) -> String {
        let mut url = self.url.read(cx).value().trim().replace("{{base}}", &self.base);
        for row in self.params.iter().filter(|r| r.on) {
            let (name, value) = (row.name.read(cx).value(), row.value.read(cx).value());
            if !name.is_empty() {
                url.push(if url.contains('?') { '&' } else { '?' });
                url.push_str(&format!("{}={}", escape(&name), escape(&value)));
            }
        }
        url
    }

    fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let id = self.current;
        // 发送中再点一次就是取消：丢掉任务，结果不再回到界面
        if matches!(self.exchanges.get(&id), Some(Exchange::Sending { .. })) {
            self.exchanges.remove(&id);
            self.show_response(window, cx);
            return cx.notify();
        }
        let headers = self.headers.iter().filter(|r| r.on).map(|r| (r.name.read(cx).value().trim().to_string(), r.value.read(cx).value().to_string()));
        let request = http::Request {
            method: self.method.read(cx).selected_value().copied().unwrap_or("GET").into(),
            url: self.resolved_url(cx),
            headers: headers.filter(|(k, _)| !k.is_empty()).collect(),
            body: self.body.read(cx).value().to_string(),
        };
        let tls = self.tls.clone();
        let work = cx.background_spawn(async move { http::send(&request, tls) });
        let task = cx.spawn_in(window, async move |this, cx| {
            let result = work.await;
            this.update_in(cx, |this, window, cx| {
                let exchange = match result {
                    Ok(response) => Exchange::Done(response),
                    Err(message) => Exchange::Failed(message.into()),
                };
                this.exchanges.insert(id, exchange);
                if this.current == id {
                    this.show_response(window, cx);
                }
                cx.notify();
            })
            .ok();
        });
        self.exchanges.insert(id, Exchange::Sending { _task: task });
        cx.notify();
    }

    fn show_response(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Exchange::Done(response)) = self.exchanges.get(&self.current) else { return };
        let text = match serde_json::from_slice::<serde_json::Value>(&response.body) {
            Ok(value) => serde_json::to_string_pretty(&value).unwrap_or_default(),
            Err(_) => String::from_utf8_lossy(&response.body).into_owned(),
        };
        self.response.update(cx, |s, cx| s.set_value(text, window, cx));
    }

    // ---- 界面 ----

    fn title_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let dark = cx.theme().is_dark();
        let selected = self.open.iter().position(|ix| *ix == self.current).unwrap_or(0);
        let tabs = self.open.iter().map(|&ix| {
            let endpoint = &self.endpoints[ix];
            Tab::new()
                .label(endpoint.name)
                .prefix(div().pl_2().child(method_label(METHODS[endpoint.method], cx)))
                .suffix(div().pr_1().child(
                    Button::new(("close", ix))
                        .ghost()
                        .xsmall()
                        .icon(IconName::Close)
                        .accessibility_label(format!("关闭 {}", endpoint.name))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.close(ix, window, cx);
                        })),
                ))
        });
        let view = cx.entity();
        TitleBar::new().h(px(44.)).bg(cx.theme().sidebar).border_b_0().child(
            h_flex()
                .flex_1()
                .min_w_0()
                .gap_2()
                .pr_2()
                .child(
                    Button::new("sidebar").ghost().small().icon(IconName::PanelLeft).tooltip("显示或隐藏侧边栏").on_click(cx.listener(|this, _, _, cx| {
                        this.sidebar = !this.sidebar;
                        cx.notify();
                    })),
                )
                .child(
                    h_flex().flex_1().min_w_0().child(
                        TabBar::new("open-requests")
                            .segmented()
                            .small()
                            .selected_index(selected)
                            .on_click(cx.listener(|this, at: &usize, window, cx| {
                                if let Some(&ix) = this.open.get(*at) {
                                    this.select(ix, window, cx);
                                }
                            }))
                            .children(tabs),
                    ),
                )
                .child(Button::new("scheme").ghost().small().icon(IconName::Palette).label(self.scheme).tooltip("配色方案").dropdown_menu({
                    let scheme = self.scheme;
                    move |menu, _, _| {
                        SCHEMES.iter().fold(menu, |menu, &(name, dark_only)| {
                            let view = view.clone();
                            menu.item(menu::PopupMenuItem::new(if dark_only { format!("{name}（深色）") } else { name.to_string() }).checked(name == scheme).on_click(move |_, _, cx| {
                                if dark_only {
                                    Theme::change(ThemeMode::Dark, None, cx);
                                }
                                apply_scheme(name, cx);
                                view.update(cx, |this, cx| {
                                    this.scheme = name;
                                    cx.notify();
                                });
                            }))
                        })
                    }
                }))
                .child(
                    Button::new("mode")
                        .ghost()
                        .small()
                        .icon(if dark { IconName::Sun } else { IconName::Moon })
                        .tooltip(if dark { "切换到浅色" } else { "切换到深色" })
                        .on_click(move |_, _, cx| Theme::change(if dark { ThemeMode::Light } else { ThemeMode::Dark }, None, cx)),
                ),
        )
    }

    fn side(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let view = cx.entity();
        div().w(px(220.)).flex_shrink_0().h_full().pl_2().pb_2().child(tree(&self.tree, move |ix, entry, _, _, cx| {
            let item = entry.item();
            if entry.is_folder() {
                return ListItem::new(ix).h(px(30.)).px_2().child(div().text_size(px(12.)).text_color(cx.theme().muted_foreground).child(item.label.clone()));
            }
            let id: usize = item.id.parse().unwrap_or(0);
            let (method, active) = {
                let this = view.read(cx);
                (METHODS[this.endpoints[id].method], this.current == id)
            };
            let view = view.clone();
            ListItem::new(ix)
                .h(px(28.))
                .px_2()
                .text_size(px(13.))
                .rounded(cx.theme().radius)
                .when(active, |item| item.bg(cx.theme().sidebar_accent))
                .child(h_flex().gap_2().child(div().w(px(46.)).child(method_label(method, cx))).child(item.label.clone()))
                .on_click(move |_, window, cx| view.update(cx, |this, cx| this.select(id, window, cx)))
        }))
    }

    fn address(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let sending = matches!(self.exchanges.get(&self.current), Some(Exchange::Sending { .. }));
        let method = self.method.read(cx).selected_value().copied().unwrap_or("GET");
        panel(cx)
            .flex()
            .items_center()
            .h(px(46.))
            .flex_shrink_0()
            .px(px(6.))
            .gap_1()
            .child(
                div()
                    .w(px(96.))
                    .font_family(cx.theme().mono_font_family.clone())
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(method_color(method, cx))
                    .child(Select::new(&self.method).appearance(false).accessibility_label("请求方法")),
            )
            .child(div().flex_1().min_w_0().font_family(cx.theme().mono_font_family.clone()).child(Input::new(&self.url).appearance(false).aria_label("请求地址")))
            .child(
                Button::new("send")
                    .map(|b| if sending { b.outline().label("取消") } else { b.primary().label("发送") })
                    .w(px(76.))
                    .on_click(cx.listener(|this, _, window, cx| this.send(window, cx))),
            )
    }

    /// 往返条：平时不占位置，发送后才出现。
    fn trip(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let theme = cx.theme();
        let strip = |color: Hsla| div().h(px(5.)).rounded_full().bg(color);
        let row = h_flex().h(px(34.)).px_3().mb_2().flex_shrink_0().text_size(px(12.)).text_color(theme.muted_foreground);
        let content = match self.exchanges.get(&self.current)? {
            Exchange::Failed(_) => return None,
            Exchange::Sending { .. } => row.child(
                strip(theme.sidebar_accent).w_full().relative().overflow_hidden().child(
                    strip(theme.link).absolute().top_0().w(relative(0.18)).with_animation(
                        "travel",
                        Animation::new(Duration::from_millis(1800)).repeat(),
                        // 去程和回程
                        |bar, t| bar.left(relative(0.82 * ease_in_out(if t < 0.5 { t * 2. } else { 2. - t * 2. }))),
                    ),
                ),
            ),
            Exchange::Done(response) => {
                let total = response.total().as_secs_f32().max(1e-6);
                // 极短的阶段也留出一点宽度，再整体归一
                let weights: Vec<f32> = response.timing.iter().map(|(_, d)| (d.as_secs_f32() / total).max(0.025)).collect();
                let sum: f32 = weights.iter().sum();
                let segments = response.timing.iter().zip(&weights).map(|((phase, d), w)| {
                    let (name, color) = match phase {
                        Phase::Dns => ("DNS", theme.link),
                        Phase::Tcp => ("TCP", theme.link),
                        Phase::Tls => ("TLS", theme.link),
                        Phase::Send => ("发送", theme.link),
                        Phase::Wait => ("等待", theme.sidebar_accent),
                        Phase::Download => ("下载", status_color(response.status, cx)),
                    };
                    let share = w / sum;
                    v_flex()
                        .w(relative(share))
                        .gap_1()
                        .child(div().h(px(16.)).whitespace_nowrap().overflow_hidden().when(share > 0.08, |e| e.child(format!("{name} {}", millis(*d)))))
                        .child(strip(color))
                });
                row.gap_4()
                    .child(h_flex().flex_1().min_w_0().gap(px(3.)).children(segments))
                    .child(div().text_size(px(16.)).font_weight(FontWeight::SEMIBOLD).text_color(theme.foreground).child(format!("{} ms", millis(response.total()))))
            }
        };
        Some(content.with_animation("appear", Animation::new(Duration::from_millis(180)), |e, t| e.opacity(t)).into_any_element())
    }

    fn table(&self, kind: Rows, cx: &mut Context<Self>) -> impl IntoElement {
        let (rows, id) = match kind {
            Rows::Params => (&self.params, "params"),
            Rows::Headers => (&self.headers, "headers"),
        };
        let mono = cx.theme().mono_font_family.clone();
        v_flex()
            .id(id)
            .size_full()
            .overflow_y_scroll()
            .children(rows.iter().map(|row| {
                let key = row.id;
                h_flex()
                    .id((id, key))
                    .h(px(36.))
                    .flex_shrink_0()
                    .pl_3()
                    .pr_2()
                    .gap_1()
                    .border_b_1()
                    .border_color(cx.theme().border)
                    .child(Checkbox::new(("on", key)).accessibility_label("启用这一行").checked(row.on).on_change(cx.listener(move |this, on, _, cx| {
                        if let Some(row) = this.rows(kind).iter_mut().find(|r| r.id == key) {
                            row.on = *on;
                        }
                        cx.notify();
                    })))
                    .child(
                        h_flex()
                            .flex_1()
                            .min_w_0()
                            .font_family(mono.clone())
                            .when(!row.on, |e| e.opacity(0.5))
                            .child(div().w(relative(0.4)).child(Input::new(&row.name).appearance(false).small()))
                            .child(div().flex_1().min_w_0().child(Input::new(&row.value).appearance(false).small())),
                    )
                    .child(Button::new(("remove", key)).ghost().xsmall().icon(IconName::Close).accessibility_label("删除这一行").on_click(cx.listener(move |this, _, _, cx| {
                        this.rows(kind).retain(|r| r.id != key);
                        cx.notify();
                    })))
            }))
            .child(h_flex().p_2().child(Button::new("add").ghost().small().icon(IconName::Plus).label(if kind == Rows::Params { "添加参数" } else { "添加请求头" }).on_click(cx.listener(
                move |this, _, window, cx| {
                    let row = this.row(Pair { on: true, ..Default::default() }, window, cx);
                    row.name.update(cx, |s, cx| s.focus(window, cx));
                    this.rows(kind).push(row);
                    cx.notify();
                },
            ))))
    }

    fn request_panel(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let count = |rows: &[Row]| rows.iter().filter(|r| r.on).count();
        let label = |name: &str, n: usize| if n > 0 { format!("{name} {n}") } else { name.to_string() };
        let tabs = TabBar::new("request-tabs")
            .segmented()
            .small()
            .selected_index(self.request_tab)
            .on_click(cx.listener(|this, ix: &usize, _, cx| {
                this.request_tab = *ix;
                cx.notify();
            }))
            .children([label("参数", count(&self.params)), "请求体".into(), label("请求头", count(&self.headers))]);
        let content = match self.request_tab {
            0 => self.table(Rows::Params, cx).into_any_element(),
            1 => Editor::new(&self.body).appearance(false).h_full().aria_label("请求体").into_any_element(),
            _ => self.table(Rows::Headers, cx).into_any_element(),
        };
        panel(cx).size_full().flex().flex_col().child(header(cx).child(tabs)).child(div().flex_1().min_h_0().child(content))
    }

    fn response_panel(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let empty = |title: SharedString, hint: SharedString| {
            v_flex().size_full().items_center().justify_center().gap_1().px_6().child(div().font_weight(FontWeight::SEMIBOLD).child(title)).child(div().text_color(muted).text_center().child(hint))
        };
        let frame = panel(cx).size_full().flex().flex_col();
        let response = match self.exchanges.get(&self.current) {
            Some(Exchange::Done(response)) => response,
            other => {
                let (title, hint) = match other {
                    Some(Exchange::Failed(message)) => ("请求失败".into(), message.clone()),
                    Some(_) => ("等待响应".into(), "随时可以点“取消”。".into()),
                    None => ("还没有响应".into(), format!("点“发送”，或按 {}", if cfg!(target_os = "macos") { "⌘↩" } else { "Ctrl+Enter" }).into()),
                };
                return frame.child(empty(title, hint));
            }
        };
        let color = status_color(response.status, cx);
        let size = response.body.len();
        let tabs = TabBar::new("response-tabs")
            .segmented()
            .small()
            .selected_index(self.response_tab)
            .on_click(cx.listener(|this, ix: &usize, _, cx| {
                this.response_tab = *ix;
                cx.notify();
            }))
            .children(["响应体", "响应头"]);
        let content = if self.response_tab == 0 && size == 0 {
            empty("没有响应体".into(), "服务端没有返回内容。".into()).into_any_element()
        } else if self.response_tab == 0 {
            Editor::new(&self.response).appearance(false).readonly(true).h_full().aria_label("响应体").into_any_element()
        } else {
            v_flex()
                .id("response-headers")
                .size_full()
                .overflow_y_scroll()
                .font_family(theme.mono_font_family.clone())
                .children(response.headers.iter().map(|(k, v)| {
                    h_flex().items_start().px_3().py_2().gap_3().border_b_1().border_color(theme.border).child(div().w(px(150.)).flex_shrink_0().text_color(muted).child(k.clone())).child(div().flex_1().min_w_0().child(v.clone()))
                }))
                .into_any_element()
        };
        frame
            .child(
                header(cx).justify_between().child(tabs).child(
                    h_flex()
                        .gap_2()
                        .pr_1()
                        .flex_shrink_0()
                        .child(div().size(px(7.)).rounded_full().bg(color))
                        .child(div().text_color(color).font_weight(FontWeight::SEMIBOLD).child(format!("{} {}", response.status, response.reason)))
                        .child(div().text_color(muted).child(if size < 1024 { format!("{size} B") } else { format!("{:.1} KB", size as f32 / 1024.) })),
                ),
            )
            .child(div().flex_1().min_h_0().child(content))
    }
}

impl Render for Roundtrip {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let (shell, text, muted, mono) = (theme.sidebar, theme.foreground, theme.muted_foreground, theme.mono_font_family.clone());
        v_flex().size_full().text_size(px(13.)).bg(shell).text_color(text).on_action(cx.listener(|this, _: &SendRequest, window, cx| this.send(window, cx))).child(self.title_bar(cx)).child(
            h_flex().flex_1().min_h_0().items_stretch().when(self.sidebar, |e| e.child(self.side(cx))).child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .p_2()
                    .pt(px(1.))
                    .child(self.address(cx))
                    .child(div().px_3().py_2().text_size(px(12.)).font_family(mono).text_color(muted).truncate().child(self.resolved_url(cx)))
                    .children(self.trip(cx))
                    .child(
                        div().flex_1().min_h_0().child(
                            h_resizable("exchange")
                                .with_handle_appearance(grip())
                                .child(resizable_panel().size_range(px(260.)..px(4000.)).child(div().size_full().pr_1().child(self.request_panel(cx))))
                                .child(resizable_panel().size_range(px(260.)..px(4000.)).child(div().size_full().pl_1().child(self.response_panel(cx)))),
                        ),
                    ),
            ),
        )
    }
}

/// 两块面板之间只画一小段把手，不画贯穿的分隔线。
fn grip() -> ResizeHandleRenderer {
    Rc::new(|handle, _, cx| {
        let color = if handle.is_active() { cx.theme().link } else { cx.theme().sidebar_accent };
        Some(div().absolute().top(relative(0.5)).mt(px(-18.)).h(px(36.)).w(px(3.)).left(px(2.)).rounded_full().bg(color).into_any_element())
    })
}

/// 浮在底面上的面板。
fn panel(cx: &App) -> Div {
    let theme = cx.theme();
    div().bg(theme.background).border_1().border_color(theme.border).rounded(theme.radius_lg).shadow_xs().overflow_hidden()
}

fn header(cx: &App) -> Div {
    h_flex().h(px(44.)).flex_shrink_0().px_2().gap_2().border_b_1().border_color(cx.theme().border)
}

fn method_color(method: &str, cx: &App) -> Hsla {
    let theme = cx.theme();
    match method {
        "GET" => theme.green,
        "DELETE" => theme.red,
        "PATCH" => theme.magenta,
        _ => theme.yellow,
    }
}

fn method_label(method: &'static str, cx: &App) -> Div {
    div().text_size(px(11.)).font_weight(FontWeight::SEMIBOLD).font_family(cx.theme().mono_font_family.clone()).text_color(method_color(method, cx)).child(method)
}

fn status_color(status: u16, cx: &App) -> Hsla {
    if status < 400 { cx.theme().green } else { cx.theme().red }
}

fn millis(duration: Duration) -> String {
    let ms = duration.as_secs_f32() * 1000.;
    if ms < 10. { format!("{ms:.1}") } else { format!("{ms:.0}") }
}

/// 查询参数转义；中文交给发送层处理，预览里保持可读。
fn escape(text: &str) -> String {
    text.chars().fold(String::new(), |mut out, c| {
        match c {
            '&' | '=' | '#' | '%' | '+' | '?' | ' ' => out.push_str(&format!("%{:02X}", c as u32)),
            c => out.push(c),
        }
        out
    })
}
