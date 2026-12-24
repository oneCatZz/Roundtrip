//! 应用状态和操作；界面分在 shell、request、response、pages、settings 几个文件里。

use crate::{
    http::{self, Event, Live, Response},
    i18n::{t, tf, tr},
    import,
    model::{self, Assert, Auth, AuthKind, Checked, Endpoint, Op, Pair, Protocol, Vars},
    settings::Prefs,
    store::{Env, Settings, Workspace},
    theme,
};
use futures_util::StreamExt as _;
use gpui_kit::{
    component::{
        input::{EditorState, InputEvent, InputState},
        table::TableState,
        tree::{TreeItem, TreeState},
        *,
    },
    *,
};
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
    time::Duration,
};

actions!([SendRequest, OpenPalette, NewRequest, CloseTab, OpenSettings]);

pub const METHODS: [&str; 7] = ["GET", "POST", "PUT", "PATCH", "DELETE", "HEAD", "OPTIONS"];

#[derive(Clone, Copy, PartialEq)]
pub enum Page {
    Request,
    Tests,
    Envs,
    Settings,
}

/// 表格里正在编辑的一行；`id` 稳定，删除其他行时不会串位。
pub struct Row {
    pub id: usize,
    pub on: bool,
    pub name: Entity<InputState>,
    pub value: Entity<InputState>,
}

pub struct AssertRow {
    pub id: usize,
    pub source: Entity<InputState>,
    pub op: Op,
    pub expect: Entity<InputState>,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Rows {
    Params,
    Headers,
}

#[derive(Clone, Copy, PartialEq)]
pub enum ReqTab {
    Params,
    Body,
    Variables,
    Headers,
    Auth,
    Asserts,
    Source,
}

#[derive(Clone, Copy, PartialEq)]
pub enum ResTab {
    Body,
    Headers,
    Asserts,
    Time,
}

#[derive(Clone, Copy, PartialEq)]
pub enum BodyView {
    Pretty,
    Table,
    Raw,
    Hex,
    Image,
}

/// 一次完成的请求，以及当时的断言结果。
pub struct Outcome {
    pub response: Response,
    pub checks: Vec<(Assert, Checked)>,
}

pub enum Exchange {
    Sending { _task: Task<()> },
    Done(Outcome),
    Failed(String),
}

pub struct Message {
    pub id: usize,
    pub event: Event,
    pub at: String,
    pub open: bool,
    pub raw: bool,
}

/// 一个长连接和它收到的内容；断开后内容还在。
#[derive(Default)]
pub struct Stream {
    pub live: Option<Live>,
    pub connected: bool,
    pub messages: Vec<Message>,
    task: Option<Task<()>>,
}

pub struct Visit {
    pub id: usize,
    pub name: String,
    pub result: Result<u16, ()>,
    pub at: String,
}

pub struct RunResult {
    pub total: Duration,
    /// 第一条没过的原因，全部通过时为空。
    pub problem: Option<String>,
    pub passed: usize,
    pub count: usize,
}

#[derive(Default)]
pub struct Runner {
    pub skip: HashSet<usize>,
    pub results: HashMap<usize, RunResult>,
    pub now: Option<usize>,
    pub task: Option<Task<()>>,
}

pub struct EnvRow {
    pub name: String,
    pub values: Vec<Entity<InputState>>,
    pub reveal: bool,
}

pub struct Roundtrip {
    /// 内置示例服务的地址，变量里写 {{demo}}。
    pub demo: String,
    pub tls: Arc<rustls::ClientConfig>,
    pub settings: Settings,
    pub fonts: Vec<String>,
    pub ws: Workspace,
    pub page: Page,
    pub open: Vec<usize>,
    pub current: Option<usize>,

    pub tree: Entity<TreeState>,
    pub filter: Entity<InputState>,
    pub show_history: bool,
    pub history: Vec<Visit>,

    pub method: String,
    pub url: Entity<InputState>,
    pub params: Vec<Row>,
    pub headers: Vec<Row>,
    pub asserts: Vec<AssertRow>,
    pub auth: AuthKind,
    pub auth_name: Entity<InputState>,
    pub auth_secret: Entity<InputState>,
    pub reveal_auth: bool,
    pub body: Entity<EditorState>,
    pub variables: Entity<EditorState>,
    pub source: Entity<EditorState>,
    pub req_tab: ReqTab,
    /// 上次载入的协议；换了协议就回到第一个标签。
    loaded: Protocol,
    /// 地址栏上一次的内容，用来分辨粘贴和手打。
    last_url: String,
    pub tab_scroll: ScrollHandle,

    pub exchanges: HashMap<usize, Exchange>,
    pub streams: HashMap<usize, Stream>,
    pub stream_scroll: ScrollHandle,
    pub response: Entity<EditorState>,
    pub grid: Entity<TableState<crate::response::Grid>>,
    pub image: Option<Arc<Image>>,
    pub res_tab: ResTab,
    pub view: BodyView,

    pub runner: Runner,
    pub env_rows: Vec<EnvRow>,
    pub new_var: Entity<InputState>,
    pub prefs: Prefs,

    next: usize,
    warned: bool,
    autosave: Option<Task<()>>,
    row_events: Vec<Subscription>,
    env_events: Vec<Subscription>,
    _events: Vec<Subscription>,
}

impl Roundtrip {
    pub fn new(demo: String, settings: Settings, fonts: Vec<String>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let tree = cx.new(|cx| TreeState::new(cx));
        let filter = cx.new(|cx| InputState::new(window, cx).placeholder(t("筛选")));
        let url = cx.new(|cx| InputState::new(window, cx).placeholder(t("输入地址，或粘贴 cURL")));
        let auth_name = cx.new(|cx| InputState::new(window, cx));
        let auth_secret = cx.new(|cx| InputState::new(window, cx).masked(true));
        let new_var = cx.new(|cx| InputState::new(window, cx).placeholder(t("变量名")));
        let editor = |language: &'static str, window: &mut Window, cx: &mut App| {
            cx.new(|cx| EditorState::new(window, cx).language(language).line_number(true).folding(true).indent_guides(false).soft_wrap(true))
        };
        let (body, variables, response) = (editor("json", window, cx), editor("json", window, cx), editor("json", window, cx));
        let source = editor("text", window, cx);
        let grid = cx.new(|cx| TableState::new(crate::response::Grid::default(), window, cx).sortable(false).col_movable(false));
        let prefs = Prefs::new(&settings, window, cx);

        let edited = |this: &mut Self, _: Entity<EditorState>, event: &InputEvent, cx: &mut Context<Self>| {
            if matches!(event, InputEvent::Change) {
                this.touch(cx);
            }
        };
        let typed = |this: &mut Self, _: Entity<InputState>, event: &InputEvent, cx: &mut Context<Self>| {
            if matches!(event, InputEvent::Change) {
                this.touch(cx);
            }
        };
        let events = vec![
            cx.subscribe_in(&url, window, |this, _, event, window, cx| match event {
                InputEvent::PressEnter { .. } => this.send(window, cx),
                InputEvent::Change => this.url_changed(window, cx),
                _ => {}
            }),
            cx.subscribe_in(&filter, window, |this, _, event, _, cx| {
                if matches!(event, InputEvent::Change) {
                    this.refresh_tree(cx);
                }
            }),
            cx.subscribe_in(&new_var, window, |this, _, event, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    this.add_var(window, cx);
                }
            }),
            cx.subscribe(&auth_name, typed),
            cx.subscribe(&auth_secret, typed),
            cx.subscribe(&body, edited),
            cx.subscribe(&variables, edited),
            cx.observe_window_appearance(window, |this, _, cx| {
                theme::apply(&this.settings, &this.fonts, cx);
                cx.notify();
            }),
            cx.on_app_quit(|this, cx| {
                this.flush(cx);
                async {}
            }),
        ];
        let ws = Workspace::empty(&settings.workspace);
        // 提示要等窗口建好才能弹，所以载入集合放到下一轮
        cx.defer_in(window, |this, window, cx| this.enter_workspace(window, cx));
        Self {
            demo,
            tls: http::tls_config(),
            settings,
            fonts,
            ws,
            page: Page::Request,
            open: vec![],
            current: None,
            tree,
            filter,
            show_history: false,
            history: vec![],
            method: "GET".into(),
            url,
            params: vec![],
            headers: vec![],
            asserts: vec![],
            auth: AuthKind::None,
            auth_name,
            auth_secret,
            reveal_auth: false,
            body,
            variables,
            source,
            req_tab: ReqTab::Params,
            loaded: Protocol::Http,
            last_url: String::new(),
            tab_scroll: ScrollHandle::new(),
            exchanges: HashMap::new(),
            streams: HashMap::new(),
            stream_scroll: ScrollHandle::new(),
            response,
            grid,
            image: None,
            res_tab: ResTab::Body,
            view: BodyView::Pretty,
            runner: Runner::default(),
            env_rows: vec![],
            new_var,
            prefs,
            next: 0,
            warned: false,
            autosave: None,
            row_events: vec![],
            env_events: vec![],
            _events: events,
        }
    }

    // ---- 工作区 ----

    /// 打开集合文件夹；全新的文件夹放入示例。
    pub fn enter_workspace(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.exchanges.clear();
        self.streams.clear();
        self.runner = Runner::default();
        self.history.clear();
        (self.open, self.current) = (vec![], None);
        self.ws = Workspace::open(&self.settings.workspace);
        if !self.ws.root.join("collections").exists() && self.ws.broken.is_empty() {
            self.seed();
            let saved = self.ws.endpoints.iter().map(|e| e.id).collect::<Vec<_>>().into_iter().try_for_each(|id| self.ws.save(id)).and_then(|_| self.ws.save_envs());
            self.report(saved, window, cx);
        }
        if self.ws.envs.is_empty() {
            self.ws.envs.push(Env { name: t("默认").to_string(), vars: Vars::new() });
        }
        for (path, error) in &self.ws.broken {
            window.push_notification((notification::NotificationType::Warning, tf("{} 读不懂，已跳过：{}", &[path, error])), cx);
        }
        let id_of = |path: &String| self.ws.endpoints.iter().find(|e| e.path == *path).map(|e| e.id);
        self.open = self.settings.open.iter().filter_map(id_of).collect();
        let current = id_of(&self.settings.current).filter(|id| self.open.contains(id)).or(self.open.first().copied()).or(self.ws.endpoints.first().map(|e| e.id));
        self.refresh_tree(cx);
        self.load_env_rows(window, cx);
        match current {
            Some(id) => self.select(id, window, cx),
            None => self.load(window, cx),
        }
    }

    fn seed(&mut self) {
        let accept = |kind: &str| vec![Pair::new("Accept", kind)];
        let json = || vec![Pair::new("Content-Type", "application/json")];
        let bearer = || Auth { kind: AuthKind::Bearer, name: String::new(), secret: "{{token}}".into() };
        let assert = |source: &str, op, expect: &str| Assert { source: source.into(), op, expect: expect.into() };
        let base = |folder: &str, name: &str, method: &str, path: &str| Endpoint { folder: folder.into(), name: name.into(), method: method.into(), url: format!("{{{{base}}}}{path}"), ..Default::default() };
        let list = [
            Endpoint {
                params: vec![Pair::new("status", "brewing"), Pair::new("limit", "20"), Pair { on: false, ..Pair::new("table", "7") }],
                headers: accept("application/json"),
                auth: bearer(),
                asserts: vec![assert("status", Op::Eq, "200"), assert("$.data[0].id", Op::Exists, ""), assert("time", Op::Lt, "800"), assert("$.total", Op::Eq, "2")],
                ..base("订单", "订单列表", "GET", "/orders")
            },
            Endpoint {
                headers: json(),
                auth: bearer(),
                body: "{\n  \"table\": 7,\n  \"items\": [\n    { \"menuId\": 1, \"qty\": 2 },\n    { \"menuId\": 3, \"qty\": 1 }\n  ]\n}".into(),
                asserts: vec![assert("status", Op::Eq, "201"), assert("$.total", Op::Eq, "72")],
                ..base("订单", "创建订单", "POST", "/orders")
            },
            Endpoint {
                headers: json(),
                auth: bearer(),
                body: "{\n  \"status\": \"done\"\n}".into(),
                asserts: vec![assert("status", Op::Eq, "200"), assert("$.status", Op::Eq, "done")],
                ..base("订单", "更新订单状态", "PATCH", "/orders/ord_1042")
            },
            Endpoint { auth: bearer(), asserts: vec![assert("status", Op::Eq, "204")], ..base("订单", "取消订单", "DELETE", "/orders/ord_1042") },
            Endpoint { protocol: Protocol::Ws, body: "{ \"type\": \"subscribe\", \"table\": 7 }".into(), ..base("实时", "订单推送", "GET", "/orders/live") },
            Endpoint { protocol: Protocol::Sse, ..base("实时", "后厨事件", "GET", "/kitchen/events") },
            Endpoint {
                headers: accept("text/csv"),
                auth: bearer(),
                asserts: vec![assert("status", Op::Eq, "200"), assert("header:content-type", Op::Contains, "csv")],
                ..base("文件", "导出订单 CSV", "GET", "/orders/export")
            },
            Endpoint { asserts: vec![assert("header:content-type", Op::Contains, "image")], ..base("文件", "菜品图片", "GET", "/menu/1/photo") },
            Endpoint {
                params: vec![Pair::new("category", "coffee")],
                asserts: vec![assert("status", Op::Eq, "200"), assert("header:content-type", Op::Contains, "json")],
                ..base("菜单", "菜单列表", "GET", "/menu")
            },
            Endpoint {
                protocol: Protocol::Graphql,
                body: "query Overview($day: String!) {\n  shop(day: $day) {\n    name\n    openOrders\n    revenue\n  }\n}".into(),
                variables: "{\n  \"day\": \"2026-12-23\"\n}".into(),
                asserts: vec![assert("$.data.shop.name", Op::Exists, "")],
                ..base("菜单", "店铺概览", "POST", "/graphql")
            },
        ];
        for endpoint in list {
            self.ws.add(endpoint);
        }
        let vars = |base: &str, token: &str| Vars::from([("base".into(), base.into()), ("token".into(), token.into())]);
        self.ws.envs = vec![Env { name: "本机示例".into(), vars: vars("{{demo}}", "sample_access_token") }, Env { name: "生产".into(), vars: vars("https://api.example.com", "") }];
    }

    /// 出错就提示；钥匙串不可用只提示一次。
    pub fn report(&mut self, result: std::io::Result<()>, window: &mut Window, cx: &mut Context<Self>) {
        if let Err(error) = result {
            window.push_notification((notification::NotificationType::Error, tf("保存失败：{}", &[&tr(&error.to_string())])), cx);
        }
        if self.ws.secrets.failed && !self.warned {
            self.warned = true;
            window.push_notification((notification::NotificationType::Warning, t("系统钥匙串不可用，密钥只保留到这次退出")), cx);
        }
    }

    pub fn endpoint(&self) -> Option<&Endpoint> {
        self.ws.get(self.current?)
    }

    pub fn refresh_tree(&mut self, cx: &mut Context<Self>) {
        let query = self.filter.read(cx).value().trim().to_lowercase();
        let items = self.ws.folders().into_iter().filter_map(|folder| {
            let leaves: Vec<_> = self
                .ws
                .endpoints
                .iter()
                .filter(|e| e.endpoint.folder == folder)
                .filter(|e| query.is_empty() || format!("{} {} {}", e.endpoint.name, e.endpoint.url, e.endpoint.badge()).to_lowercase().contains(&query))
                .map(|e| TreeItem::new(e.id.to_string(), e.endpoint.name.clone()))
                .collect();
            let label = if folder.is_empty() { t("未分类") } else { folder.clone().into() };
            (!leaves.is_empty()).then(|| TreeItem::new(format!("/{folder}"), label).expanded(true).children(leaves))
        });
        let items: Vec<_> = items.collect();
        self.tree.update(cx, |tree, cx| tree.set_items(items, cx));
        self.mark_tree(cx);
        cx.notify();
    }

    /// 目录的选中行跟着当前接口走。
    pub fn mark_tree(&mut self, cx: &mut Context<Self>) {
        let item = self.current.map(|id| TreeItem::new(id.to_string(), ""));
        self.tree.update(cx, |tree, cx| tree.set_selected_item(item.as_ref(), cx));
    }

    // ---- 编辑 ----

    /// 有改动：刷新界面，停下来 0.6 秒后写入文件。
    pub fn touch(&mut self, cx: &mut Context<Self>) {
        self.autosave = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(600)).await;
            this.update(cx, |this, cx| this.flush(cx)).ok();
        }));
        cx.notify();
    }

    /// 立刻写入文件和设置。
    pub fn flush(&mut self, cx: &mut Context<Self>) {
        self.autosave = None;
        self.store(cx);
        let id = self.current;
        let result = id.map_or(Ok(()), |id| self.ws.save(id)).and_then(|_| self.ws.save_envs());
        let path = |id: &usize| self.ws.path_of(*id).to_string();
        self.settings.open = self.open.iter().map(path).filter(|p| !p.is_empty()).collect();
        self.settings.current = id.as_ref().map(path).unwrap_or_default();
        let result = result.and(self.settings.save());
        cx.defer(move |cx| {
            // 自动保存没有窗口上下文，借活动窗口来提示
            if let (Err(error), Some(window)) = (result, cx.active_window()) {
                window.update(cx, |_, window, cx| window.push_notification((notification::NotificationType::Error, tf("保存失败：{}", &[&tr(&error.to_string())])), cx)).ok();
            }
        });
    }

    fn input(&mut self, text: &str, hint: &'static str, window: &mut Window, cx: &mut Context<Self>) -> Entity<InputState> {
        let state = cx.new(|cx| InputState::new(window, cx).placeholder(t(hint)).default_value(text.to_string()));
        self.row_events.push(cx.subscribe(&state, |this, _, event, cx| {
            if matches!(event, InputEvent::Change) {
                this.touch(cx);
            }
        }));
        state
    }

    pub fn row(&mut self, pair: &Pair, window: &mut Window, cx: &mut Context<Self>) -> Row {
        self.next += 1;
        Row { id: self.next, on: pair.on, name: self.input(&pair.name, "名称", window, cx), value: self.input(&pair.value, "值", window, cx) }
    }

    pub fn assert_row(&mut self, assert: &Assert, window: &mut Window, cx: &mut Context<Self>) -> AssertRow {
        self.next += 1;
        AssertRow { id: self.next, source: self.input(&assert.source, "取值", window, cx), op: assert.op, expect: self.input(&assert.expect, "期望值", window, cx) }
    }

    pub fn rows(&mut self, kind: Rows) -> &mut Vec<Row> {
        match kind {
            Rows::Params => &mut self.params,
            Rows::Headers => &mut self.headers,
        }
    }

    /// 把界面上的内容存回当前接口。
    pub fn store(&mut self, cx: &App) {
        let text = |state: &Entity<InputState>| state.read(cx).value().to_string();
        let read = |rows: &[Row]| rows.iter().map(|r| Pair { on: r.on, name: text(&r.name), value: text(&r.value) }).filter(|p| !p.name.is_empty() || !p.value.is_empty()).collect();
        let (params, headers) = (read(&self.params), read(&self.headers));
        let asserts = self.asserts.iter().map(|a| Assert { source: text(&a.source), op: a.op, expect: text(&a.expect) }).filter(|a| !a.source.is_empty()).collect();
        let auth = if self.auth == AuthKind::None { Auth::default() } else { Auth { kind: self.auth, name: if self.auth == AuthKind::Bearer { String::new() } else { text(&self.auth_name) }, secret: text(&self.auth_secret) } };
        let (url, body, variables, method) = (text(&self.url), self.body.read(cx).value().to_string(), self.variables.read(cx).value().to_string(), self.method.clone());
        let Some(endpoint) = self.current.and_then(|id| self.ws.get_mut(id)) else { return };
        *endpoint = Endpoint { url, params, headers, asserts, auth, body, variables, method, ..std::mem::take(endpoint) };
    }

    /// 把当前接口的内容放到界面上。
    pub fn load(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let endpoint = self.endpoint().cloned().unwrap_or_default();
        self.row_events.clear();
        self.method = endpoint.method.clone();
        self.auth = endpoint.auth.kind;
        self.reveal_auth = false;
        self.last_url = endpoint.url.clone();
        self.url.update(cx, |s, cx| s.set_value(endpoint.url, window, cx));
        self.auth_name.update(cx, |s, cx| s.set_value(endpoint.auth.name, window, cx));
        self.auth_secret.update(cx, |s, cx| {
            s.set_masked(true, window, cx);
            s.set_value(endpoint.auth.secret, window, cx);
        });
        self.body.update(cx, |s, cx| s.set_value(endpoint.body, window, cx));
        self.variables.update(cx, |s, cx| s.set_value(endpoint.variables, window, cx));
        self.params = endpoint.params.iter().map(|p| self.row(p, window, cx)).collect();
        self.headers = endpoint.headers.iter().map(|p| self.row(p, window, cx)).collect();
        self.asserts = endpoint.asserts.iter().map(|a| self.assert_row(a, window, cx)).collect();
        let tabs = crate::request::tabs(endpoint.protocol);
        if endpoint.protocol != self.loaded || !tabs.contains(&self.req_tab) {
            self.req_tab = tabs[0];
        }
        self.loaded = endpoint.protocol;
        if let Some(at) = self.open.iter().position(|id| Some(*id) == self.current) {
            self.tab_scroll.scroll_to_item(at);
        }
        if self.req_tab == ReqTab::Source {
            self.show_source(window, cx);
        }
        self.show_response(window, cx);
        self.mark_tree(cx);
        cx.notify();
    }

    pub fn show_source(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.store(cx);
        let text = self.endpoint().map(model::to_toml).unwrap_or_default();
        self.source.update(cx, |s, cx| s.set_value(text, window, cx));
    }

    /// 在地址栏粘贴 cURL 就整条导入；带查询参数的地址把参数拆进表格。
    fn url_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.url.read(cx).value().to_string();
        // 上一刻还不是 curl 开头，说明是整条粘贴的；手打的命令不要打到一半就导入
        let pasted = !std::mem::replace(&mut self.last_url, text.clone()).trim_start().starts_with("cur");
        if pasted
            && text.trim_start().starts_with("curl ")
            && let Ok(list) = import::parse(&text)
        {
            // 地址栏里的命令不该留在原来的接口上
            let old = self.endpoint().map(|e| e.url.clone()).unwrap_or_default();
            self.url.update(cx, |s, cx| s.set_value(old, window, cx));
            let count = self.add_all(list, window, cx);
            window.push_notification(tf("已导入 {} 个接口", &[&count.to_string()]), cx);
            return;
        }
        self.touch(cx);
    }

    pub fn select(&mut self, id: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.ws.get(id).is_none() {
            return;
        }
        if !self.open.contains(&id) {
            self.open.push(id);
        }
        self.page = Page::Request;
        if self.current != Some(id) {
            if self.current.is_some() {
                self.flush(cx);
            }
            self.current = Some(id);
            self.load(window, cx);
        }
        self.touch(cx);
    }

    pub fn close(&mut self, id: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(at) = self.open.iter().position(|o| *o == id) else { return };
        self.flush(cx);
        self.open.remove(at);
        // 关掉标签也断开它的长连接
        if let Some(stream) = self.streams.get_mut(&id) {
            stream.live = None;
        }
        if self.current == Some(id) {
            self.current = self.open.get(at.min(self.open.len().saturating_sub(1))).copied();
            self.load(window, cx);
        }
        self.touch(cx);
    }

    /// 加入一批接口并打开第一个，返回数量。
    pub fn add_all(&mut self, list: Vec<Endpoint>, window: &mut Window, cx: &mut Context<Self>) -> usize {
        self.flush(cx);
        let ids: Vec<usize> = list.into_iter().map(|e| self.ws.add(e)).collect();
        let saved = ids.iter().try_for_each(|id| self.ws.save(*id));
        self.report(saved, window, cx);
        self.filter.update(cx, |s, cx| s.set_value("", window, cx));
        self.show_history = false;
        if let Some(first) = ids.first() {
            self.select(*first, window, cx);
        }
        self.refresh_tree(cx);
        ids.len()
    }

    pub fn duplicate(&mut self, id: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.store(cx);
        if let Some(mut copy) = self.ws.get(id).cloned() {
            copy.name = tf("{} 副本", &[&copy.name]);
            self.add_all(vec![copy], window, cx);
        }
    }

    pub fn delete(&mut self, id: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.close(id, window, cx);
        self.exchanges.remove(&id);
        self.streams.remove(&id);
        self.runner.results.remove(&id);
        self.history.retain(|h| h.id != id);
        let removed = self.ws.remove(id);
        self.report(removed, window, cx);
        self.refresh_tree(cx);
    }

    // ---- 环境 ----

    pub fn env_index(&self) -> usize {
        self.ws.envs.iter().position(|e| e.name == self.settings.env).unwrap_or(0)
    }

    pub fn vars(&self) -> Vars {
        let mut vars = self.ws.envs.get(self.env_index()).map(|e| e.vars.clone()).unwrap_or_default();
        for value in vars.values_mut() {
            *value = value.replace("{{demo}}", &self.demo);
        }
        vars.insert("demo".into(), self.demo.clone());
        vars
    }

    pub fn load_env_rows(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.env_events.clear();
        let mut names: Vec<String> = vec![];
        for env in &self.ws.envs {
            for name in env.vars.keys() {
                if !names.contains(name) {
                    names.push(name.clone());
                }
            }
        }
        self.env_rows = names
            .into_iter()
            .map(|name| {
                let values = (0..self.ws.envs.len()).map(|ix| {
                    let value = self.ws.envs[ix].vars.get(&name).cloned().unwrap_or_default();
                    let state = cx.new(|cx| InputState::new(window, cx).masked(model::is_secret(&name)).default_value(value));
                    let key = name.clone();
                    self.env_events.push(cx.subscribe(&state, move |this, state, event, cx| {
                        if matches!(event, InputEvent::Change) {
                            let value = state.read(cx).value().to_string();
                            if let Some(env) = this.ws.envs.get_mut(ix) {
                                env.vars.insert(key.clone(), value);
                            }
                            this.touch(cx);
                        }
                    }));
                    state
                });
                EnvRow { values: values.collect(), name, reveal: false }
            })
            .collect();
        cx.notify();
    }

    pub fn add_var(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.new_var.read(cx).value().trim().to_string();
        if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || "_-.".contains(c)) {
            window.push_notification((notification::NotificationType::Warning, t("变量名只能用字母、数字、点、_ 和 -")), cx);
            return;
        }
        for env in &mut self.ws.envs {
            env.vars.entry(name.clone()).or_default();
        }
        self.new_var.update(cx, |s, cx| s.set_value("", window, cx));
        self.load_env_rows(window, cx);
        self.touch(cx);
    }

    // ---- 发送 ----

    /// 当前接口替换变量后的真实地址；`encode` 为假时保留可读的中文。
    pub fn resolved_url(endpoint: &Endpoint, vars: &Vars) -> String {
        let mut url = model::substitute(endpoint.url.trim(), vars);
        for p in endpoint.params.iter().filter(|p| p.on && !p.name.is_empty()) {
            url.push(if url.contains('?') { '&' } else { '?' });
            url += &format!("{}={}", escape(&model::substitute(&p.name, vars)), escape(&model::substitute(&p.value, vars)));
        }
        url
    }

    /// 组装请求；缺变量时说明缺哪个。
    pub fn build(endpoint: &Endpoint, vars: &Vars) -> Result<http::Request, String> {
        let sub = |text: &str| -> Result<String, String> {
            match model::missing(text, vars) {
                Some(name) => Err(format!("变量 {{{{{name}}}}} 在当前环境里没有值")),
                None => Ok(model::substitute(text, vars)),
            }
        };
        sub(&endpoint.url)?;
        for p in endpoint.params.iter().filter(|p| p.on) {
            sub(&p.name)?;
            sub(&p.value)?;
        }
        let mut headers = vec![];
        for h in endpoint.headers.iter().filter(|h| h.on && !h.name.trim().is_empty()) {
            headers.push((sub(h.name.trim())?, sub(&h.value)?));
        }
        let (name, secret) = (sub(&endpoint.auth.name)?, sub(&endpoint.auth.secret)?);
        match endpoint.auth.kind {
            AuthKind::None => {}
            AuthKind::Bearer => headers.push(("Authorization".into(), format!("Bearer {secret}"))),
            AuthKind::Basic => {
                use base64::Engine as _;
                headers.push(("Authorization".into(), format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("{name}:{secret}")))));
            }
            AuthKind::Key if name.is_empty() => return Err("API Key 还没有填请求头名称".into()),
            AuthKind::Key => headers.push((name, secret)),
        }
        let mut request = http::Request { method: endpoint.method.clone(), url: Self::resolved_url(endpoint, vars), headers, body: String::new() };
        match endpoint.protocol {
            Protocol::Http => request.body = sub(&endpoint.body)?,
            Protocol::Graphql => {
                let variables = sub(&endpoint.variables)?;
                let variables: serde_json::Value = if variables.trim().is_empty() { serde_json::json!({}) } else { serde_json::from_str(&variables).map_err(|_| "GraphQL 变量不是有效的 JSON")? };
                request.method = "POST".into();
                request.body = serde_json::json!({ "query": endpoint.body, "variables": variables }).to_string();
                if !request.headers.iter().any(|(k, _)| k.eq_ignore_ascii_case("content-type")) {
                    request.headers.push(("Content-Type".into(), "application/json".into()));
                }
            }
            Protocol::Ws | Protocol::Sse => request.method = "GET".into(),
        }
        Ok(request)
    }

    pub fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.current else { return };
        self.flush(cx);
        let Some(endpoint) = self.ws.get(id).cloned() else { return };
        if endpoint.protocol.is_live() {
            return self.toggle_stream(id, &endpoint, window, cx);
        }
        // 发送中再点一次就是取消：丢掉任务，结果不再回到界面
        if matches!(self.exchanges.get(&id), Some(Exchange::Sending { .. })) {
            self.exchanges.remove(&id);
            return cx.notify();
        }
        let work = self.execute(&endpoint, cx);
        let task = cx.spawn_in(window, async move |this, cx| {
            let result = work.await;
            this.update_in(cx, |this, window, cx| {
                let status = result.as_ref().map(|o| o.response.status).map_err(|_| ());
                this.history.insert(0, Visit { id, name: endpoint.name.clone(), result: status, at: clock("%H:%M") });
                this.history.truncate(50);
                this.exchanges.insert(id, match result {
                    Ok(outcome) => Exchange::Done(outcome),
                    Err(message) => Exchange::Failed(message),
                });
                if this.current == Some(id) {
                    this.show_response(window, cx);
                }
                cx.notify();
            })
            .ok();
        });
        self.exchanges.insert(id, Exchange::Sending { _task: task });
        cx.notify();
    }

    /// 在后台发送并检查断言。
    pub fn execute(&self, endpoint: &Endpoint, cx: &App) -> Task<Result<Outcome, String>> {
        let vars = self.vars();
        let request = Self::build(endpoint, &vars);
        let (tls, asserts) = (self.tls.clone(), endpoint.asserts.clone());
        cx.background_spawn(async move {
            let response = http::send(&request?, tls)?;
            let json = serde_json::from_slice(&response.body).ok();
            let checks = asserts.into_iter().map(|a| (a.clone(), model::check(&a, &response, json.as_ref(), &vars))).collect();
            Ok(Outcome { response, checks })
        })
    }

    fn toggle_stream(&mut self, id: usize, endpoint: &Endpoint, window: &mut Window, cx: &mut Context<Self>) {
        let request = Self::build(endpoint, &self.vars());
        let (tls, websocket) = (self.tls.clone(), endpoint.protocol == Protocol::Ws);
        let stream = self.streams.entry(id).or_default();
        if stream.live.take().is_some() {
            return cx.notify();
        }
        let request = match request {
            Ok(request) => request,
            Err(message) => {
                self.push_message(id, Event::Closed(message), cx);
                return;
            }
        };
        let (tx, mut rx) = futures_channel::mpsc::unbounded();
        stream.live = Some(http::live(request, websocket, tls, move |event| tx.unbounded_send(event).is_ok()));
        stream.task = Some(cx.spawn_in(window, async move |this, cx| {
            while let Some(event) = rx.next().await {
                if this.update(cx, |this, cx| this.push_message(id, event, cx)).is_err() {
                    break;
                }
            }
        }));
        cx.notify();
    }

    fn push_message(&mut self, id: usize, event: Event, cx: &mut Context<Self>) {
        self.next += 1;
        let key = self.next;
        let Some(stream) = self.streams.get_mut(&id) else { return };
        match event {
            Event::Open => stream.connected = true,
            Event::Closed(_) => (stream.connected, stream.live) = (false, None),
            _ => {}
        }
        stream.messages.push(Message { id: key, event, at: clock("%H:%M:%S"), open: false, raw: false });
        if stream.messages.len() > 500 {
            stream.messages.remove(0);
        }
        if self.current == Some(id) {
            // 停在底部才跟着滚，正在往上翻或展开时不打扰
            let near = (self.stream_scroll.max_offset().y + self.stream_scroll.offset().y).abs() < px(40.);
            if near && !self.streams[&id].messages.iter().any(|m| m.open) {
                self.stream_scroll.scroll_to_bottom();
            }
            cx.notify();
        }
    }

    pub fn copy(&self, text: String, done: &'static str, window: &mut Window, cx: &mut App) {
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        window.push_notification(t(done), cx);
    }

    // ---- 批量测试 ----

    pub fn testable(&self) -> impl Iterator<Item = (usize, &Endpoint)> {
        self.ws.endpoints.iter().filter(|e| !e.endpoint.protocol.is_live() && !e.endpoint.asserts.is_empty()).map(|e| (e.id, &e.endpoint))
    }

    pub fn run_tests(&mut self, cx: &mut Context<Self>) {
        // 运行中再点就是停止
        if self.runner.task.take().is_some() {
            self.runner.now = None;
            return cx.notify();
        }
        self.flush(cx);
        self.runner.results.clear();
        let ids: Vec<usize> = self.testable().map(|(id, _)| id).filter(|id| !self.runner.skip.contains(id)).collect();
        self.runner.task = Some(cx.spawn(async move |this, cx| {
            for id in ids {
                let Ok(Some(work)) = this.update(cx, |this, cx| {
                    this.runner.now = Some(id);
                    cx.notify();
                    this.ws.get(id).cloned().map(|e| this.execute(&e, cx))
                }) else {
                    continue;
                };
                let result = summarize(work.await);
                this.update(cx, |this, cx| {
                    this.runner.results.insert(id, result);
                    cx.notify();
                })
                .ok();
            }
            this.update(cx, |this, cx| {
                (this.runner.now, this.runner.task) = (None, None);
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }
}

fn summarize(result: Result<Outcome, String>) -> RunResult {
    match result {
        Ok(outcome) => {
            let failed = outcome.checks.iter().find(|(_, c)| !c.ok).map(|(a, c)| describe(a, c));
            RunResult { total: outcome.response.total(), problem: failed, passed: outcome.checks.iter().filter(|(_, c)| c.ok).count(), count: outcome.checks.len() }
        }
        Err(message) => RunResult { total: Duration::ZERO, problem: Some(message), passed: 0, count: 0 },
    }
}

fn describe(assert: &Assert, checked: &Checked) -> String {
    let got = checked.got.as_deref().map_or_else(|| "没有这个值".to_string(), |g| g.chars().take(60).collect());
    match assert.op {
        Op::Exists => format!("{} 应该存在", assert.source),
        op => format!("{} 期望 {} {}，实际 {got}", assert.source, op.label(), assert.expect),
    }
}

fn clock(format: &str) -> String {
    chrono::Local::now().format(format).to_string()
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test; // gpui 也导出了一个 test

    #[test]
    fn builds_requests() {
        let vars = Vars::from([("base".into(), "http://a".into()), ("t".into(), "密 1".into())]);
        let mut e = Endpoint { method: "POST".into(), url: "{{base}}/x?z=1".into(), params: vec![Pair::new("q", "a&b 茶"), Pair { on: false, ..Pair::new("no", "{{nope}}") }], ..Default::default() };
        e.auth = Auth { kind: AuthKind::Basic, name: "u".into(), secret: "p".into() };
        let r = Roundtrip::build(&e, &vars).unwrap();
        assert_eq!(r.url, "http://a/x?z=1&q=a%26b%20茶");
        assert_eq!(r.headers, vec![("Authorization".to_string(), "Basic dTpw".to_string())]);
        e.body = "{{nope}}".into();
        assert!(Roundtrip::build(&e, &vars).unwrap_err().contains("{{nope}}"));

        let e = Endpoint { protocol: Protocol::Graphql, url: "{{base}}".into(), body: "query { a { b } }".into(), variables: "{\"k\": \"{{t}}\"}".into(), ..Default::default() };
        let r = Roundtrip::build(&e, &vars).unwrap();
        let body: serde_json::Value = serde_json::from_str(&r.body).unwrap();
        assert_eq!((r.method.as_str(), body["variables"]["k"].as_str(), body["query"].as_str()), ("POST", Some("密 1"), Some("query { a { b } }")));
    }
}
