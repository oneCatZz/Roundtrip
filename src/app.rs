//! 应用状态和操作；界面分在 shell、request、response、pages、settings 几个文件里。

use crate::{
    automation::{self, Effects, Refresh},
    cookies::{self, Jar},
    funcs,
    history::{self, History, Visit},
    hints::{self, Picks, Place},
    http::{self, Event, Hop, Live, Phase, Response, Sent},
    i18n::{t, tf, tr},
    import,
    model::{self, Assert, Auth, AuthKind, BodyKind, Checked, Endpoint, Extract, Extracted, Field, Grant, Group, OAuth, Op, Pair, Protocol, Vars},
    net::{self, Net, Proxy, Route},
    oauth::{self, Login, Plan, Token},
    settings::Prefs,
    shell::{toast, toast_with},
    store::{self, Env, ProxyMode, Settings, Workspace},
};
use futures_util::StreamExt as _;
use gpui_kit::{
    component::{
        input::{EditorState, InputEvent, InputState, TextDecorationCollection},
        list::ListState,
        table::TableState,
        tree::{TreeEvent, TreeItem, TreeState},
        *,
    },
    *,
};
use std::{
    collections::{HashMap, HashSet},
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};

actions!([SendRequest, OpenPalette, NewRequest, CloseTab, OpenSettings, PasteCurl, FindInResponse, AssertHere, ExtractHere, CopyJsonValue, CopyJsonKey, CopyJsonPath, CopyJsonObject, FilterJsonHere]);

pub const METHODS: [&str; 7] = ["GET", "POST", "PUT", "PATCH", "DELETE", "HEAD", "OPTIONS"];

#[derive(Clone, Copy, PartialEq)]
pub enum Page {
    Request,
    Tests,
    Envs,
    Cookies,
    Settings,
}

/// 表格里正在编辑的一行；`id` 稳定，删除其他行时不会串位。
pub struct Row {
    pub id: usize,
    pub on: bool,
    pub name: Entity<InputState>,
    pub value: Entity<InputState>,
    pub picks: Entity<ListState<Picks>>,
    /// 名称的联想。
    pub names: Entity<ListState<Picks>>,
    /// 表单里选了文件的一项，`value` 是路径。
    pub file: bool,
    /// 表单里这一项自己的 Content-Type。
    pub mime: String,
}

pub struct AssertRow {
    pub id: usize,
    pub source: Entity<InputState>,
    pub op: Op,
    pub expect: Entity<InputState>,
}

pub struct ExtractRow {
    pub id: usize,
    pub name: Entity<InputState>,
    pub source: Entity<InputState>,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Rows {
    Params,
    Headers,
    Form,
    /// 分组设置里的公共请求头。
    Group,
}

impl Rows {
    pub fn headers(self) -> bool {
        matches!(self, Self::Headers | Self::Group)
    }
}

/// 正在改的是谁的鉴权。
#[derive(Clone, Copy, PartialEq)]
pub enum Whose {
    Request,
    Group,
}

/// 编辑鉴权用的输入框，请求和分组设置各有一份。
pub struct AuthForm {
    pub kind: AuthKind,
    pub name: Entity<InputState>,
    pub secret: Entity<InputState>,
    pub name_picks: Entity<ListState<Picks>>,
    pub secret_picks: Entity<ListState<Picks>>,
    pub reveal: bool,
    pub grant: Grant,
    pub basic: bool,
    pub token_url: Entity<InputState>,
    pub auth_url: Entity<InputState>,
    pub scope: Entity<InputState>,
    pub port: Entity<InputState>,
}

impl AuthForm {
    fn new(window: &mut Window, cx: &mut Context<Roundtrip>) -> Self {
        let mut input = |hint: &'static str| cx.new(|cx| InputState::new(window, cx).placeholder(hint));
        let (name, token_url, auth_url, scope) = (input(""), input("https://example.com/oauth/token"), input("https://example.com/oauth/authorize"), input("read write"));
        let secret = cx.new(|cx| InputState::new(window, cx).masked(true));
        let port = cx.new(|cx| InputState::new(window, cx).validate(|text, _| text.len() <= 5 && text.chars().all(|c| c.is_ascii_digit())));
        let (name_picks, secret_picks) = (hints::picks(&name, Place::Text, window, cx), hints::picks(&secret, Place::Secret, window, cx));
        Self { kind: AuthKind::Inherit, name, secret, name_picks, secret_picks, reveal: false, grant: Grant::Client, basic: false, token_url, auth_url, scope, port }
    }

    fn inputs(&self) -> [&Entity<InputState>; 6] {
        [&self.name, &self.secret, &self.token_url, &self.auth_url, &self.scope, &self.port]
    }

    /// 用不到的内容不留着。
    pub fn read(&self, cx: &App) -> (Auth, OAuth) {
        let text = |state: &Entity<InputState>| state.read(cx).value().to_string();
        let named = matches!(self.kind, AuthKind::Basic | AuthKind::Key | AuthKind::OAuth2);
        let auth = Auth {
            kind: self.kind,
            name: if named { text(&self.name) } else { String::new() },
            secret: if matches!(self.kind, AuthKind::Inherit | AuthKind::None) { String::new() } else { text(&self.secret) },
        };
        if self.kind != AuthKind::OAuth2 {
            return (auth, OAuth::default());
        }
        let port = text(&self.port).parse().ok().filter(|port| *port > 0).unwrap_or(OAuth::default().port);
        (auth, OAuth { grant: self.grant, token_url: text(&self.token_url), auth_url: text(&self.auth_url), scope: text(&self.scope), port, basic: self.basic })
    }

    fn fill(&mut self, auth: &Auth, oauth: &OAuth, window: &mut Window, cx: &mut Context<Roundtrip>) {
        (self.kind, self.grant, self.basic, self.reveal) = (auth.kind, oauth.grant, oauth.basic, false);
        for (state, text) in [(&self.name, &auth.name), (&self.token_url, &oauth.token_url), (&self.auth_url, &oauth.auth_url), (&self.scope, &oauth.scope)] {
            state.update(cx, |s, cx| s.set_value(hints::tokens(text, 0), window, cx));
        }
        self.port.update(cx, |s, cx| s.set_value(oauth.port.to_string(), window, cx));
        self.secret.update(cx, |s, cx| {
            s.set_masked(true, window, cx);
            s.set_value(auth.secret.clone(), window, cx);
        });
    }
}

/// “分组设置”弹窗里正在编辑的内容。
pub struct GroupForm {
    pub actions: crate::automation::GroupActions,
    pub token_path: Entity<InputState>,
    pub before: Entity<EditorState>,
    pub after: Entity<EditorState>,
    pub folder: String,
    pub base: Entity<InputState>,
    pub headers: Vec<Row>,
    pub auth: AuthForm,
}

#[derive(Clone, Copy, PartialEq)]
pub enum ReqTab {
    Params,
    Body,
    Variables,
    Headers,
    Auth,
    Asserts,
    Extracts,
    Options,
    Scripts,
    Note,
    Source,
}

#[derive(Clone, Copy, PartialEq)]
pub enum ResTab {
    Body,
    Headers,
    Request,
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
    pub sent: Sent,
    /// 可用的查看方式；判断要读完整个响应体，所以收到时算好。
    pub views: &'static [BodyView],
    pub response: Response,
    pub checks: Vec<(Assert, Checked)>,
    pub extracted: Vec<Extracted>,
    /// 得到这个响应之前经过的重定向。
    pub hops: Vec<Hop>,
}

pub enum Exchange {
    Sending { since: Instant, _task: Task<()> },
    Done(Box<Outcome>),
    Failed(String),
}

pub struct Message {
    pub id: usize,
    pub event: Event,
    pub at: String,
    pub open: bool,
    pub raw: bool,
    /// 内容很长的消息展开后才有：是不是 JSON，以及格式化和原文各自的内容。
    pub json: bool,
    pub big: [Option<crate::response::Big>; 2],
}

/// 一个长连接和它收到的内容；断开后内容还在。HTTP 请求只有响应是事件流时才有。
#[derive(Default)]
pub struct Stream {
    pub raw: Option<crate::sse::RawSse>,
    pub raw_view: Option<crate::sse::View>,
    pub live: Option<Live>,
    pub connected: bool,
    pub messages: Vec<Message>,
    pub scroll: ScrollHandle,
    pub unread: usize,
    task: Option<Task<()>>,
    /// 事件流从什么时候开始收，收完就清空；以及定时更新耗时的任务。
    since: Option<Instant>,
    timer: Option<Task<()>>,
    /// 对应的历史记录。
    visit: Option<usize>,
}

impl Stream {
    pub fn near_bottom(&self) -> bool {
        (self.scroll.max_offset().y + self.scroll.offset().y).abs() < px(40.)
    }
}

/// 发出去这么久还没有响应，“发送”才变成“取消”；在这之前再点多半是连点，不能当成取消。
const GRACE: Duration = Duration::from_millis(500);

/// 正在看的一条历史记录，内容是从文件里读出来的。
pub struct Past {
    pub visit: Visit,
    /// 当时的请求，用来重发。
    pub endpoint: Endpoint,
    pub content: Exchange,
}

pub struct RunResult {
    pub total: Duration,
    /// 第一条没过的原因，全部通过时为空。
    pub problem: Option<String>,
    pub passed: usize,
    pub count: usize,
    /// 没通过以后又试了几次。
    pub retried: usize,
}

#[derive(Default)]
pub struct Runner {
    /// 只跑这个分组和它下面的，空表示全部。
    pub scope: Option<String>,
    pub skip: HashSet<usize>,
    pub results: HashMap<usize, RunResult>,
    pub now: Option<usize>,
    pub task: Option<Task<()>>,
}

pub struct EnvRow {
    pub id: usize,
    /// 已经存下的变量名；刚添加、还没填好名字的为空。
    pub key: String,
    pub name: Entity<InputState>,
    /// 当前环境里的值。
    pub value: Entity<InputState>,
    pub reveal: bool,
    _events: [Subscription; 2],
}

pub struct Roundtrip {
    /// 当前项目的 Cookie。
    pub jar: cookies::Shared,
    /// OAuth 2.0 的令牌。
    pub vault: oauth::Shared,
    /// 正在获取令牌，丢掉就是取消。
    pub login: Option<Task<()>>,
    pub settings: Settings,
    pub fonts: Vec<String>,
    pub ws: Workspace,
    pub page: Page,
    pub open: Vec<usize>,
    pub current: Option<usize>,

    pub tree: Entity<TreeState>,
    pub filter: Entity<InputState>,
    pub show_history: bool,
    pub history: History,
    /// 响应面板正在看的历史记录，空表示看最新的。
    pub past: Option<Past>,
    /// 正在从文件里读的历史记录。
    opening: Option<Task<()>>,
    /// 和哪一条历史记录对比，以及对比的结果。
    pub versus: Option<crate::response::Versus>,

    pub method: String,
    pub url: Entity<InputState>,
    pub url_picks: Entity<ListState<Picks>>,
    pub params: Vec<Row>,
    pub headers: Vec<Row>,
    pub kind: BodyKind,
    pub form: Vec<Row>,
    pub file: String,
    pub asserts: Vec<AssertRow>,
    pub extracts: Vec<ExtractRow>,
    pub stay: bool,
    pub timeout: Entity<InputState>,
    pub auth: AuthForm,
    pub group_form: GroupForm,
    pub note: Entity<EditorState>,
    pub before: Entity<EditorState>,
    pub after: Entity<EditorState>,
    pub script_log: HashMap<usize, String>,
    pub body: Entity<EditorState>,
    pub variables: Entity<EditorState>,
    /// 这两个编辑器里标出来的 `{{名称}}`。
    marks: [TextDecorationCollection; 2],
    pub source: Entity<EditorState>,
    pub req_tab: ReqTab,
    /// 上次载入的协议；换了协议就回到第一个标签。
    pub loaded: Protocol,
    pub tab_scroll: ScrollHandle,

    pub exchanges: HashMap<usize, Exchange>,
    pub streams: HashMap<usize, Stream>,
    copied: Option<(usize, &'static str, usize, Task<()>)>,
    pub response: Entity<EditorState>,
    pub grid: Entity<TableState<crate::response::Grid>>,
    pub image: Option<Arc<RenderImage>>,
    /// 太长、放不进编辑器的响应体。
    pub lines: Option<crate::lines::Lines>,
    /// 正在后台整理响应体。
    pub preparing: Option<Task<()>>,
    /// 在响应体里搜索，或者按 JSON 路径筛选。
    pub find: Entity<InputState>,
    pub find_open: bool,
    pub finding: Option<Task<()>>,
    /// 正在用的 JSON 路径，空表示显示全部。
    pub path: String,
    /// 按路径没有找到内容。
    pub missed: bool,
    pub matches: Option<usize>,
    pub res_tab: ResTab,
    pub view: BodyView,

    pub runner: Runner,
    pub env_rows: Vec<EnvRow>,
    pub env_scroll: ScrollHandle,
    pub prefs: Prefs,
    pub update: crate::update::Update,

    next: usize,
    warned: bool,
    /// 请求体里 JSON 写错的地方。
    pub fault: Option<model::Fault>,
    autosave: Option<Task<()>>,
    row_events: Vec<Subscription>,
    _events: Vec<Subscription>,
}

impl Roundtrip {
    pub fn new(settings: Settings, fonts: Vec<String>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let tree = cx.new(|cx| TreeState::new(cx));
        let filter = cx.new(|cx| InputState::new(window, cx).placeholder(t("筛选")));
        let url = cx.new(|cx| InputState::new(window, cx).placeholder(t("输入地址，或粘贴 cURL")));
        let auth = AuthForm::new(window, cx);
        let base = cx.new(|cx| InputState::new(window, cx).placeholder("https://api.example.com"));
        let script = |cx: &mut Context<Self>, window: &mut Window| cx.new(|cx| EditorState::new(window, cx).language("javascript").soft_wrap(true));
        let before = script(cx, window);
        let after = script(cx, window);
        let group_form = GroupForm {
            actions: Default::default(),
            token_path: cx.new(|cx| InputState::new(window, cx).placeholder("$.data.access_token")),
            before: script(cx, window),
            after: script(cx, window),
            folder: String::new(),
            base,
            headers: vec![],
            auth: AuthForm::new(window, cx),
        };
        let note = cx.new(|cx| EditorState::new(window, cx).language("markdown").line_number(false).soft_wrap(true).placeholder(t("写给自己和同事看的说明，可以用 Markdown，不会发送")));
        let timeout = cx.new(|cx| InputState::new(window, cx).validate(|text, _| text.len() <= 6 && text.chars().all(|c| c.is_ascii_digit())));
        let find = cx.new(|cx| InputState::new(window, cx).placeholder(t("搜索，或 $.路径")));
        let editor = |language: &'static str, window: &mut Window, cx: &mut App| {
            cx.new(|cx| EditorState::new(window, cx).language(language).line_number(true).folding(true).indent_guides(false).soft_wrap(true))
        };
        let (body, variables, response) = (editor("json", window, cx), editor("json", window, cx), editor("json", window, cx));
        let marks = [(&body, true), (&variables, false)].map(|(state, query)| {
            let completer = Rc::new(hints::Completer { view: cx.weak_entity(), query });
            state.update(cx, |s, cx| {
                s.lsp_mut().completion_provider = Some(completer.clone());
                s.lsp_mut().hover_provider = Some(completer);
                s.lsp_mut().completion_menu.max_width = px(640.);
                s.create_decorations_collection(vec![], cx)
            })
        });
        let url_picks = hints::picks(&url, Place::Url, window, cx);
        let source = editor("text", window, cx);
        let grid = cx.new(|cx| TableState::new(crate::response::Grid::default(), window, cx).sortable(false).col_movable(false));
        let prefs = Prefs::new(&settings, &fonts, window, cx);

        let edited = |this: &mut Self, _: Entity<EditorState>, event: &InputEvent, cx: &mut Context<Self>| {
            if matches!(event, InputEvent::Change) {
                this.mark_editors(cx);
                this.touch(cx);
            }
        };
        let typed = |this: &mut Self, state: Entity<InputState>, event: &InputEvent, cx: &mut Context<Self>| {
            if matches!(event, InputEvent::Change) {
                hints::mark(&state, cx);
                this.touch(cx);
            }
        };
        let mut events = vec![
            cx.subscribe_in(&url, window, |this, state, event, window, cx| match event {
                InputEvent::PressEnter { .. } => this.send(window, cx),
                InputEvent::Change => {
                    hints::mark(state, cx);
                    this.touch(cx);
                }
                _ => {}
            }),
            cx.subscribe_in(&filter, window, |this, _, event, _, cx| {
                if matches!(event, InputEvent::Change) {
                    this.refresh_tree(cx);
                }
            }),
            cx.subscribe(&tree, |this, _, event: &TreeEvent, cx| {
                let (id, shut) = match event {
                    TreeEvent::Collapsed(id) => (id, true),
                    TreeEvent::Expanded(id) => (id, false),
                };
                // 筛选时分组总是展开的，这时的收起不用记
                if this.filtering(cx) {
                    return;
                }
                let folder = id.trim_start_matches('/').to_string();
                this.settings.collapsed.retain(|f| *f != folder);
                if shut {
                    this.settings.collapsed.push(folder);
                }
                this.touch(cx);
            }),
            cx.subscribe_in(&find, window, |this, _, event, window, cx| match event {
                InputEvent::Change => this.find_changed(window, cx),
                InputEvent::PressEnter { shift, .. } => this.find_next(!shift, cx),
                _ => {}
            }),
            cx.subscribe(&timeout, typed),
            cx.subscribe(&before, edited),
            cx.subscribe(&after, edited),
            cx.subscribe(&note, edited),
            cx.subscribe(&body, edited),
            cx.subscribe(&variables, edited),
            cx.observe_window_appearance(window, |this, _, cx| {
                this.apply_appearance(cx);
                cx.notify();
            }),
            cx.observe_window_bounds(window, |this, window, cx| this.keep_frame(window, cx)),
            cx.on_app_quit(|this, cx| {
                this.settle_vars(cx);
                this.flush(cx);
                history::settle();
                async {}
            }),
        ];
        events.extend(auth.inputs().map(|state| cx.subscribe(state, typed)));
        // 分组设置点了“保存”才存，这里只管把变量标出来
        events.extend(group_form.auth.inputs().into_iter().chain([&group_form.base]).map(|state| {
            cx.subscribe(state, |_, state, event, cx| {
                if matches!(event, InputEvent::Change) {
                    hints::mark(&state, cx);
                    cx.notify();
                }
            })
        }));
        // 焦点不在输入框里时按粘贴。刚打开时没有焦点，只有全局的动作收得到
        let (view, handle) = (cx.weak_entity(), window.window_handle());
        App::on_action(cx, move |_: &PasteCurl, cx| {
            let view = view.clone();
            cx.defer(move |cx| {
                handle
                    .update(cx, |_, window, cx| {
                        if !window.has_active_dialog(cx) {
                            view.update(cx, |this, cx| this.paste_curl(window, cx)).ok();
                        }
                    })
                    .ok();
            });
        });
        let ws = Workspace::empty(&settings.workspace);
        // 提前把系统里信任的证书读好，第一次发送不用等
        cx.background_spawn(async { net::tls(false, "").ok() }).detach();
        // 提示要等窗口建好才能弹，所以载入集合放到下一轮
        cx.defer_in(window, |this, window, cx| {
            this.enter_workspace(window, cx);
            if this.settings.check_updates {
                this.check_update(window, cx);
            }
        });
        Self {
            jar: Default::default(),
            vault: Default::default(),
            login: None,
            settings,
            fonts,
            ws,
            page: Page::Request,
            open: vec![],
            current: None,
            tree,
            filter,
            show_history: false,
            history: History::default(),
            past: None,
            opening: None,
            versus: None,
            method: "GET".into(),
            url,
            url_picks,
            params: vec![],
            headers: vec![],
            kind: BodyKind::None,
            form: vec![],
            file: String::new(),
            asserts: vec![],
            extracts: vec![],
            stay: false,
            timeout,
            auth,
            group_form,
            note,
            before,
            after,
            script_log: HashMap::new(),
            body,
            variables,
            marks,
            source,
            req_tab: ReqTab::Params,
            loaded: Protocol::Http,
            tab_scroll: ScrollHandle::new(),
            exchanges: HashMap::new(),
            streams: HashMap::new(),
            copied: None,
            response,
            grid,
            image: None,
            lines: None,
            preparing: None,
            find,
            find_open: false,
            finding: None,
            path: String::new(),
            missed: false,
            matches: None,
            res_tab: ResTab::Body,
            view: BodyView::Pretty,
            runner: Runner::default(),
            env_rows: vec![],
            env_scroll: ScrollHandle::new(),
            prefs,
            update: Default::default(),
            next: 0,
            warned: false,
            fault: None,
            autosave: None,
            row_events: vec![],
            _events: events,
        }
    }

    // ---- 工作区 ----

    /// 打开集合文件夹，没有就建一个空的。
    pub fn enter_workspace(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.script_log.clear();
        self.exchanges.clear();
        self.streams.clear();
        self.runner = Runner::default();
        self.login = None;
        self.jar = Arc::new(Jar::open(store::cookie_path(&self.settings.workspace)).into());
        (self.open, self.current) = (vec![], None);
        self.ws = Workspace::open(&self.settings.workspace);
        let created = std::fs::create_dir_all(self.ws.root.join("collections"));
        self.report(created, window, cx);
        if self.ws.envs.is_empty() {
            self.ws.envs.push(Env::blank());
        }
        for (path, error) in &self.ws.broken {
            window.push_notification(toast(notification::NotificationType::Warning, tf("{} 读不懂，已跳过：{}", &[path, error])), cx);
        }
        let id_of = |path: &String| self.ws.endpoints.iter().find(|e| e.path == *path).map(|e| e.id);
        let ids: HashMap<&str, usize> = self.ws.endpoints.iter().map(|e| (e.path.as_str(), e.id)).collect();
        self.history = History::open(store::history_path(&self.ws.root), |path| ids.get(path).copied());
        self.open = self.settings.open.iter().filter_map(id_of).collect();
        let current = id_of(&self.settings.current).filter(|id| self.open.contains(id)).or(self.open.first().copied()).or(self.ws.endpoints.first().map(|e| e.id));
        self.refresh_tree(cx);
        self.env_rows.clear();
        self.load_env_rows(window, cx);
        match current {
            Some(id) => self.select(id, window, cx),
            None => self.load(window, cx),
        }
    }

    /// 出错就提示；钥匙串不可用只提示一次。
    pub fn report(&mut self, result: std::io::Result<()>, window: &mut Window, cx: &mut Context<Self>) {
        if let Err(error) = result {
            window.push_notification(toast(notification::NotificationType::Error, tf("保存失败：{}", &[&tr(&error.to_string())])), cx);
        }
        if self.ws.secrets.failed && !self.warned {
            self.warned = true;
            window.push_notification(toast(notification::NotificationType::Warning, t("系统钥匙串不可用，密钥只保留到这次退出")), cx);
        }
    }

    pub fn endpoint(&self) -> Option<&Endpoint> {
        self.ws.get(self.current?)
    }

    /// 搜索时比对的内容：分组、名称、方法、原始地址和替换变量后的地址。
    pub fn search_text(endpoint: &Endpoint, vars: &Vars) -> String {
        format!("{} {} {} {} {}", endpoint.folder, endpoint.name, endpoint.badge(), endpoint.url, Self::resolved_url(endpoint, vars)).to_lowercase()
    }

    /// 是否符合侧边栏的筛选；空格分开的几个词要同时符合。
    pub fn found(&self, id: usize, cx: &App) -> bool {
        let query = self.filter.read(cx).value().to_lowercase();
        if query.trim().is_empty() {
            return true;
        }
        self.ws.get(id).is_some_and(|endpoint| {
            let text = Self::search_text(&self.ws.resolve(endpoint), &self.vars());
            query.split_whitespace().all(|word| text.contains(word))
        })
    }

    fn filtering(&self, cx: &App) -> bool {
        !self.filter.read(cx).value().trim().is_empty()
    }

    pub fn refresh_tree(&mut self, cx: &mut Context<Self>) {
        let filtering = self.filtering(cx);
        let items = self.ws.folders().into_iter().filter_map(|folder| {
            let leaves: Vec<_> = self
                .ws
                .endpoints
                .iter()
                .filter(|e| e.endpoint.folder == folder)
                .filter(|e| self.found(e.id, cx))
                .map(|e| TreeItem::new(e.id.to_string(), e.endpoint.name.clone()))
                .collect();
            let label = if folder.is_empty() { t("未分类") } else { folder.clone().into() };
            let expanded = filtering || !self.settings.collapsed.contains(&folder);
            (!leaves.is_empty()).then(|| TreeItem::new(format!("/{folder}"), label).expanded(expanded).children(leaves))
        });
        let items: Vec<_> = items.collect();
        self.tree.update(cx, |tree, cx| tree.set_items(items, cx));
        self.mark_tree(cx);
        cx.notify();
    }

    /// 目录的选中行跟着当前接口走，在别的页面就不选。接口在收起的分组里也不选，免得把分组又撑开。
    pub fn mark_tree(&mut self, cx: &mut Context<Self>) {
        let item = self.current.filter(|_| self.page == Page::Request).map(|id| SharedString::from(id.to_string()));
        self.tree.update(cx, |tree, cx| {
            let ix = item.and_then(|item| tree.index_of(&item));
            tree.set_selected_index(ix, cx);
        });
    }

    /// 记住窗口的位置和大小，下次启动照着打开。
    fn keep_frame(&mut self, window: &Window, cx: &mut Context<Self>) {
        // 最小化的途中查到的总是“没有最大化”，不能记
        #[cfg(windows)]
        if crate::tray::minimized() {
            return;
        }
        let (bounds, maximized) = match window.window_bounds() {
            WindowBounds::Windowed(bounds) => (bounds, false),
            WindowBounds::Maximized(bounds) | WindowBounds::Fullscreen(bounds) => (bounds, true),
        };
        let frame = store::Frame { x: bounds.origin.x.into(), y: bounds.origin.y.into(), width: bounds.size.width.into(), height: bounds.size.height.into(), maximized };
        if self.settings.window != Some(frame) {
            self.settings.window = Some(frame);
            self.touch(cx);
        }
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
        // 变量的值或主题可能变了
        self.mark_editors(cx);
        // 先读一次，没变就不去写钥匙串
        let password = self.prefs.proxy_password(cx);
        if self.settings.network.proxy == ProxyMode::Manual && self.ws.secrets.get(store::PROXY_KEY).unwrap_or_default() != password {
            self.ws.secrets.set(store::PROXY_KEY, &password);
        }
        let id = self.current;
        let result = id.map_or(Ok(()), |id| self.ws.save(id)).and_then(|_| self.ws.save_envs());
        let paths = self.ws.endpoints.iter().map(|e| (e.id, e.path.as_str())).collect();
        drop(self.history.follow(&paths));
        let path = |id: &usize| self.ws.path_of(*id).to_string();
        self.settings.open = self.open.iter().map(path).filter(|p| !p.is_empty()).collect();
        self.settings.current = id.as_ref().map(path).unwrap_or_default();
        let result = result.and(self.settings.save());
        self.check_body(cx);
        cx.defer(move |cx| {
            // 自动保存没有窗口上下文，借活动窗口来提示
            if let (Err(error), Some(window)) = (result, cx.active_window()) {
                window.update(cx, |_, window, cx| window.push_notification(toast(notification::NotificationType::Error, tf("保存失败：{}", &[&tr(&error.to_string())])), cx)).ok();
            }
        });
    }

    /// 标出请求体和 GraphQL 变量里的 `{{名称}}`。
    fn mark_editors(&self, cx: &mut Context<Self>) {
        let vars = self.vars();
        for (state, marks) in [&self.body, &self.variables].into_iter().zip(&self.marks) {
            let list = hints::decorations(&state.read(cx).value(), &vars, cx);
            marks.set(list, cx);
        }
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
        let (name, value) = (self.input(&pair.name, "名称", window, cx), self.input(&pair.value, "值", window, cx));
        for state in [&name, &value] {
            hints::mark(state, cx);
            self.row_events.push(cx.subscribe(state, |_, state, event, cx| {
                if matches!(event, InputEvent::Change) {
                    hints::mark(&state, cx);
                }
            }));
        }
        let (names, picks) = (hints::picks(&name, Place::Text, window, cx), hints::picks(&value, Place::Text, window, cx));
        Row { id: self.next, on: pair.on, name, value, names, picks, file: false, mime: String::new() }
    }

    pub fn header_row(&mut self, pair: &Pair, window: &mut Window, cx: &mut Context<Self>) -> Row {
        let mut row = self.row(pair, window, cx);
        row.picks = hints::picks(&row.value, Place::HeaderValue(row.name.clone()), window, cx);
        row.names = hints::picks(&row.name, Place::HeaderName, window, cx);
        row
    }

    pub fn form_row(&mut self, field: &Field, window: &mut Window, cx: &mut Context<Self>) -> Row {
        let pair = Pair { on: field.on, name: field.name.clone(), value: field.value.clone() };
        Row { file: field.file, mime: field.mime.clone(), ..self.row(&pair, window, cx) }
    }

    pub fn assert_row(&mut self, assert: &Assert, window: &mut Window, cx: &mut Context<Self>) -> AssertRow {
        self.next += 1;
        AssertRow { id: self.next, source: self.input(&assert.source, "取值", window, cx), op: assert.op, expect: self.input(&assert.expect, "期望值", window, cx) }
    }

    pub fn extract_row(&mut self, rule: &Extract, window: &mut Window, cx: &mut Context<Self>) -> ExtractRow {
        self.next += 1;
        ExtractRow { id: self.next, name: self.input(&rule.name, "变量名", window, cx), source: self.input(&rule.source, "取值", window, cx) }
    }

    pub fn rows(&mut self, kind: Rows) -> &mut Vec<Row> {
        match kind {
            Rows::Params => &mut self.params,
            Rows::Headers => &mut self.headers,
            Rows::Form => &mut self.form,
            Rows::Group => &mut self.group_form.headers,
        }
    }

    /// 把界面上的内容存回当前接口。
    pub fn store(&mut self, cx: &App) {
        let text = |state: &Entity<InputState>| state.read(cx).value().to_string();
        let (params, headers) = (pairs(&self.params, cx), pairs(&self.headers, cx));
        let form = self.form.iter().map(|r| Field { on: r.on, name: text(&r.name), value: text(&r.value), file: r.file, mime: r.mime.clone() }).filter(|f| !f.name.is_empty() || !f.value.is_empty()).collect();
        let (kind, file) = (self.kind, self.file.clone());
        let asserts = self.asserts.iter().map(|a| Assert { source: text(&a.source), op: a.op, expect: text(&a.expect) }).filter(|a| !a.source.is_empty()).collect();
        let extracts = self.extracts.iter().map(|x| Extract { name: text(&x.name).trim().into(), source: text(&x.source) }).filter(|x| !x.name.is_empty() || !x.source.is_empty()).collect();
        let (stay, timeout) = (self.stay, text(&self.timeout).parse().ok());
        let (auth, oauth) = self.auth.read(cx);
        let before = self.before.read(cx).value().to_string();
        let after = self.after.read(cx).value().to_string();
        let note = self.note.read(cx).value().to_string();
        let (url, body, variables, method) = (text(&self.url), self.body.read(cx).value().to_string(), self.variables.read(cx).value().to_string(), self.method.clone());
        let Some(endpoint) = self.current.and_then(|id| self.ws.get_mut(id)) else { return };
        *endpoint = Endpoint { url, params, headers, asserts, extracts, stay, timeout, auth, oauth, kind, body, form, file, variables, method, note, before, after, ..std::mem::take(endpoint) };
    }

    /// 把当前接口的内容放到界面上。
    pub fn load(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let endpoint = self.endpoint().cloned().unwrap_or_default();
        self.row_events.clear();
        self.method = endpoint.method.clone();
        // 什么都没填过的，等选了类型再编辑
        let blank = endpoint.protocol == Protocol::Http && endpoint.kind == BodyKind::Text && endpoint.body.is_empty() && endpoint.content_type().is_none();
        self.kind = if blank { BodyKind::None } else { endpoint.kind };
        self.form = endpoint.form.iter().map(|f| self.form_row(f, window, cx)).collect();
        self.file = endpoint.file.clone();
        self.auth.fill(&endpoint.auth, &endpoint.oauth, window, cx);
        self.before.update(cx, |s, cx| s.set_value(endpoint.before, window, cx));
        self.after.update(cx, |s, cx| s.set_value(endpoint.after, window, cx));
        self.note.update(cx, |s, cx| s.set_value(endpoint.note, window, cx));
        self.url.update(cx, |s, cx| s.set_value(hints::tokens(&endpoint.url, 0), window, cx));
        self.body.update(cx, |s, cx| s.set_value(endpoint.body, window, cx));
        self.variables.update(cx, |s, cx| s.set_value(endpoint.variables, window, cx));
        self.mark_editors(cx);
        self.params = endpoint.params.iter().map(|p| self.row(p, window, cx)).collect();
        self.headers = endpoint.headers.iter().map(|p| self.header_row(p, window, cx)).collect();
        self.asserts = endpoint.asserts.iter().map(|a| self.assert_row(a, window, cx)).collect();
        self.extracts = endpoint.extracts.iter().map(|x| self.extract_row(x, window, cx)).collect();
        self.stay = endpoint.stay;
        self.timeout.update(cx, |s, cx| s.set_value(endpoint.timeout.map(|t| t.to_string()).unwrap_or_default(), window, cx));
        (self.past, self.opening, self.versus) = (None, None, None);
        self.find_open = false;
        self.find.update(cx, |s, cx| s.set_value("", window, cx));
        let tabs = crate::request::tabs(endpoint.protocol);
        if endpoint.protocol != self.loaded || !tabs.contains(&self.req_tab) {
            self.req_tab = tabs[0];
        }
        self.loaded = endpoint.protocol;
        self.leave_body(cx);
        if let Some(at) = self.open.iter().position(|id| Some(*id) == self.current) {
            self.tab_scroll.scroll_to_item(at);
        }
        if self.req_tab == ReqTab::Source {
            self.show_source(window, cx);
        }
        self.show_response(window, cx);
        self.mark_tree(cx);
        self.check_body(cx);
        cx.notify();
    }

    pub fn show_source(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.store(cx);
        let text = self.endpoint().map(model::to_toml).unwrap_or_default();
        self.source.update(cx, |s, cx| s.set_value(text, window, cx));
    }

    /// 是 cURL 命令就导入成新接口，不改动当前的接口；不是就返回 false。
    pub fn import_curl(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !import::is_curl(text) {
            return false;
        }
        match import::parse(text) {
            Ok(list) => {
                self.import_all(list, window, cx);
            }
            Err(error) => window.push_notification(toast(notification::NotificationType::Warning, tr(&error)), cx),
        }
        true
    }

    /// 加入导入的接口，并提示加了什么、放在哪里。
    pub fn import_all(&mut self, list: Vec<Endpoint>, window: &mut Window, cx: &mut Context<Self>) {
        let count = self.add_all(list, window, cx);
        let detail = self.endpoint().map(|e| match e.folder.split('/').next() {
            Some(folder) if count > 1 && !folder.is_empty() => tf("放在“{}”分组", &[folder]),
            _ => format!("{}  {}", e.badge(), e.name),
        });
        let title = tf("已导入 {} 个接口", &[&count.to_string()]);
        window.push_notification(toast_with(notification::NotificationType::Success, title, detail.map(Into::into)), cx);
    }

    /// 导入剪贴板里的 cURL 命令。
    pub fn paste_curl(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = cx.read_from_clipboard().and_then(|item| item.text()).unwrap_or_default();
        if !self.import_curl(&text, window, cx) {
            window.push_notification(toast(notification::NotificationType::Warning, t("剪贴板里不是 cURL 命令")), cx);
        }
    }

    pub fn select(&mut self, id: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.ws.get(id).is_none() {
            return;
        }
        if !self.open.contains(&id) {
            self.open.push(id);
        }
        self.page = Page::Request;
        self.mark_tree(cx);
        if self.current != Some(id) {
            if self.current.is_some() {
                self.flush(cx);
            }
            self.current = Some(id);
            self.load(window, cx);
        } else {
            self.leave_past(window, cx);
        }
        self.touch(cx);
    }

    pub fn close(&mut self, id: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(at) = self.open.iter().position(|o| *o == id) else { return };
        self.flush(cx);
        self.open.remove(at);
        // 关掉标签就断开长连接，并释放收到的内容；还在发送的让它发完
        self.streams.remove(&id);
        if !matches!(self.exchanges.get(&id), Some(Exchange::Sending { .. })) {
            self.exchanges.remove(&id);
        }
        if self.current == Some(id) {
            self.current = self.open.get(at.min(self.open.len().saturating_sub(1))).copied();
            self.load(window, cx);
        }
        self.touch(cx);
    }

    /// 关掉其他标签；`keep` 为空就全部关掉。
    pub fn close_tabs(&mut self, keep: Option<usize>, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(id) = keep {
            self.select(id, window, cx);
        }
        for id in self.open.clone() {
            if Some(id) != keep {
                self.close(id, window, cx);
            }
        }
    }

    /// 加入一批接口并打开第一个，返回数量。
    pub fn add_all(&mut self, list: Vec<Endpoint>, window: &mut Window, cx: &mut Context<Self>) -> usize {
        self.flush(cx);
        let ids: Vec<usize> = list
            .into_iter()
            .map(|mut e| {
                e.infer_body();
                self.ws.add(e)
            })
            .collect();
        let saved = ids.iter().try_for_each(|id| self.ws.save(*id));
        self.report(saved, window, cx);
        // 新加的要看得见，所在的分组收起了就展开
        for id in &ids {
            if let Some(endpoint) = self.ws.get(*id) {
                self.settings.collapsed.retain(|f| *f != endpoint.folder);
            }
        }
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
        if let Some(saved) = self.history.forget(id) {
            self.watch(saved, window, cx);
        }
        let removed = self.ws.remove(id);
        self.report(removed, window, cx);
        self.refresh_tree(cx);
    }

    /// 一个分组里的接口。
    pub fn group(&self, folder: &str) -> Vec<usize> {
        self.ws.endpoints.iter().filter(|e| e.endpoint.folder == folder).map(|e| e.id).collect()
    }

    /// 给分组改名，和已有的分组同名就合并。中途出错就停下，没移走的留在原来的分组。
    pub fn rename_group(&mut self, old: &str, new: &str, window: &mut Window, cx: &mut Context<Self>) {
        if old == new {
            return;
        }
        self.flush(cx);
        let mut result = Ok(());
        for id in self.group(old) {
            if let Some(endpoint) = self.ws.get_mut(id) {
                endpoint.folder = new.into();
            }
            result = self.ws.save(id);
            if result.is_err() {
                if let Some(endpoint) = self.ws.get_mut(id) {
                    endpoint.folder = old.into();
                }
                break;
            }
        }
        let result = result.and_then(|_| self.ws.move_group(old, Some(new)));
        if result.is_ok() && let Some(p) = self.settings.project_mut() && let Some(actions) = p.automation.remove(old) {
            p.automation.insert(new.into(), actions);
        }
        for folder in self.settings.collapsed.iter_mut().filter(|f| *f == old) {
            *folder = new.into();
        }
        self.report(result, window, cx);
        self.refresh_tree(cx);
        self.touch(cx);
    }

    pub fn delete_group(&mut self, folder: &str, window: &mut Window, cx: &mut Context<Self>) {
        for id in self.group(folder) {
            self.delete(id, window, cx);
        }
        if self.group(folder).is_empty() {
            let removed = self.ws.move_group(folder, None);
            if removed.is_ok() && let Some(p) = self.settings.project_mut() {
                p.automation.remove(folder);
            }
            self.report(removed, window, cx);
        }
        self.settings.collapsed.retain(|f| f != folder);
        self.touch(cx);
    }

    /// 拖动一个接口：放到另一个接口的前面或后面，没有就放在分组的最后。
    pub fn move_to(&mut self, id: usize, folder: &str, near: Option<(usize, bool)>, window: &mut Window, cx: &mut Context<Self>) {
        // 放在一个接口后面，就是放在同一组的下一个前面；没有下一个就是最后
        let before = near.and_then(|(near, after)| {
            let mut rest = self.ws.endpoints.iter().filter(|e| e.endpoint.folder == folder).map(|e| e.id).skip_while(|e| *e != near);
            rest.nth(after as usize)
        });
        // 放在自己身上，或者本来就在那里
        if before == Some(id) || near.is_some_and(|(near, _)| near == id) {
            return;
        }
        self.flush(cx);
        let moved = self.ws.arrange(id, folder, before);
        self.report(moved, window, cx);
        self.refresh_tree(cx);
        self.touch(cx);
    }

    /// 把一个分组的公共设置放到弹窗的输入框里。
    pub fn load_group(&mut self, folder: &str, window: &mut Window, cx: &mut Context<Self>) {
        let group = self.ws.group(folder);
        let actions = self.settings.project().and_then(|p| p.automation.get(folder)).cloned().unwrap_or_default();
        self.group_form.token_path.update(cx, |s, cx| s.set_value(actions.path.clone(), window, cx));
        self.group_form.before.update(cx, |s, cx| s.set_value(actions.before.clone(), window, cx));
        self.group_form.after.update(cx, |s, cx| s.set_value(actions.after.clone(), window, cx));
        self.group_form.actions = actions;
        self.group_form.folder = folder.into();
        self.group_form.base.update(cx, |s, cx| s.set_value(hints::tokens(&group.base, 0), window, cx));
        self.group_form.headers = group.headers.iter().map(|p| self.header_row(p, window, cx)).collect();
        self.group_form.auth.fill(&group.auth, &group.oauth, window, cx);
    }

    pub fn save_group(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let form = &self.group_form;
        let (auth, oauth) = form.auth.read(cx);
        let group = Group { base: form.base.read(cx).value().trim().into(), headers: pairs(&form.headers, cx), auth, oauth };
        let folder = form.folder.clone();
        let mut actions = form.actions.clone();
        actions.path = form.token_path.read(cx).value().trim().to_string();
        actions.before = form.before.read(cx).value().to_string();
        actions.after = form.after.read(cx).value().to_string();
        actions.refresh &= group.auth.kind == AuthKind::Bearer;
        if actions.refresh && let Err(reason) = actions.token_key(&group.auth.secret).and_then(|_| actions.login_endpoint(&self.ws)) {
            window.push_notification(toast(notification::NotificationType::Warning, tr(&reason)), cx);
            return false;
        }
        let saved = self.ws.set_group(&folder, group);
        let ok = saved.is_ok();
        if saved.is_ok() && let Some(p) = self.settings.project_mut() {
            p.automation.insert(folder, actions);
            self.touch(cx);
        }
        self.report(saved, window, cx);
        // 侧边栏的筛选会比对完整的地址
        self.refresh_tree(cx);
        ok
    }

    // ---- OAuth 2.0 ----

    pub fn auth_form_mut(&mut self, whose: Whose) -> &mut AuthForm {
        match whose {
            Whose::Request => &mut self.auth,
            Whose::Group => &mut self.group_form.auth,
        }
    }

    /// 界面上正在编辑的鉴权，跟随分组的换成分组的。
    pub fn auth_draft(&self, whose: Whose, cx: &App) -> Endpoint {
        let (form, folder) = match whose {
            Whose::Request => (&self.auth, self.endpoint().map(|e| e.folder.clone()).unwrap_or_default()),
            // 从上一级开始找，不看自己存着的
            Whose::Group => (&self.group_form.auth, self.group_form.folder.rsplit_once('/').map(|(parent, _)| parent.to_string()).unwrap_or_default()),
        };
        let (auth, oauth) = form.read(cx);
        self.ws.resolve(&Endpoint { folder, auth, oauth, ..Default::default() })
    }

    /// 获取一个新令牌，需要登录的打开浏览器；正在获取时再点就是取消。
    pub fn fetch_token(&mut self, whose: Whose, window: &mut Window, cx: &mut Context<Self>) {
        if self.login.take().is_some() {
            return cx.notify();
        }
        let (draft, vars) = (self.auth_draft(whose, cx), self.vars());
        let network = self.network(&Endpoint::default(), cx);
        let code = draft.oauth.grant == Grant::Code;
        let ready = self.plan(&draft, &vars).and_then(|plan| {
            let plan = plan.ok_or("这里没有用 OAuth 2.0")?;
            let login = code.then(|| Login::start(plan.clone())).transpose()?;
            Ok((plan, login))
        });
        let (plan, login) = match ready {
            Ok(ready) => ready,
            Err(message) => return window.push_notification(toast(notification::NotificationType::Warning, tr(&message)), cx),
        };
        if let Some(login) = &login {
            cx.open_url(&login.url);
        }
        let guard = Cancel::default();
        let stop = guard.0.clone();
        let work = cx.background_spawn(async move {
            let net = network()?;
            match login {
                Some(login) => login.finish(&net, &stop),
                None => {
                    let stale = plan.saved().map(|t| t.access);
                    plan.token(&net, &stop, stale.as_deref()).map(drop)
                }
            }
        });
        self.login = Some(cx.spawn_in(window, async move |this, cx| {
            let _guard = guard;
            let result = work.await;
            this.update_in(cx, |this, window, cx| {
                this.login = None;
                if code {
                    cx.activate(true);
                }
                let note = match result {
                    Ok(()) => toast(notification::NotificationType::Success, t("已获取令牌")),
                    Err(message) => toast(notification::NotificationType::Error, tr(&message)),
                };
                window.push_notification(note, cx);
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    // ---- 环境 ----

    pub fn env_index(&self) -> usize {
        self.ws.envs.iter().position(|e| e.name == self.settings.env).unwrap_or(0)
    }

    pub fn vars(&self) -> Vars {
        self.ws.envs.get(self.env_index()).map(|e| e.vars.clone()).unwrap_or_default()
    }

    pub fn set_env(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.settle_vars(cx);
        let Some(env) = self.ws.envs.get(ix) else { return };
        self.settings.env = env.name.clone();
        self.load_env_rows(window, cx);
        self.touch(cx);
    }

    /// 列出所有环境用到的变量名，值取当前环境的。还没填好名字的行留着。
    pub fn load_env_rows(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let drafts: Vec<EnvRow> = std::mem::take(&mut self.env_rows).into_iter().filter(|r| r.key.is_empty()).collect();
        let current = self.env_index();
        let mut names: Vec<String> = vec![];
        for env in &self.ws.envs {
            for name in env.vars.keys() {
                if !names.contains(name) {
                    names.push(name.clone());
                }
            }
        }
        for name in names {
            let value = self.ws.envs.get(current).and_then(|e| e.vars.get(&name)).cloned().unwrap_or_default();
            let row = self.env_row(name, value, window, cx);
            self.env_rows.push(row);
        }
        self.env_rows.extend(drafts);
        cx.notify();
    }

    fn env_row(&mut self, key: String, value: String, window: &mut Window, cx: &mut Context<Self>) -> EnvRow {
        self.next += 1;
        let id = self.next;
        let name = cx.new(|cx| InputState::new(window, cx).placeholder(t("变量名")).default_value(key.clone()));
        let value = cx.new(|cx| InputState::new(window, cx).placeholder(t("值")).masked(model::is_secret(&key)).default_value(value));
        let events = [
            cx.subscribe_in(&name, window, move |this, _, event, window, cx| match event {
                InputEvent::Change => this.mask_var(id, window, cx),
                InputEvent::PressEnter { .. } => {
                    if let Some(row) = this.env_rows.iter().find(|r| r.id == id) {
                        row.value.update(cx, |s, cx| s.focus(window, cx));
                    }
                }
                // 离开输入框才改名，免得输到一半的名字也存进去
                InputEvent::Blur => this.name_var(id, window, cx),
                _ => {}
            }),
            cx.subscribe_in(&value, window, move |this, state, event, window, cx| match event {
                InputEvent::Change => {
                    let Some(key) = this.env_rows.iter().find(|r| r.id == id).map(|r| r.key.clone()).filter(|k| !k.is_empty()) else { return };
                    let (current, value) = (this.env_index(), state.read(cx).value().to_string());
                    if let Some(env) = this.ws.envs.get_mut(current) {
                        env.vars.insert(key, value);
                    }
                    this.touch(cx);
                }
                // 在最后一行按回车，接着填下一个
                InputEvent::PressEnter { .. } => {
                    if this.env_rows.last().is_some_and(|r| r.id == id && !r.key.is_empty()) {
                        this.add_var(window, cx);
                    }
                }
                _ => {}
            }),
        ];
        EnvRow { id, key, name, value, reveal: false, _events: events }
    }

    /// 名字像密钥的，值显示成圆点。
    pub fn mask_var(&mut self, id: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(row) = self.env_rows.iter().find(|r| r.id == id) else { return };
        let masked = !row.reveal && model::is_secret(&row.name.read(cx).value());
        row.value.update(cx, |s, cx| s.set_masked(masked, window, cx));
        cx.notify();
    }

    /// 在最下面加一个空行。
    pub fn add_var(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let row = self.env_row(String::new(), String::new(), window, cx);
        row.name.update(cx, |s, cx| s.focus(window, cx));
        self.env_rows.push(row);
        self.env_scroll.scroll_to_bottom();
        cx.notify();
    }

    pub fn drop_var(&mut self, id: usize, cx: &mut Context<Self>) {
        let Some(at) = self.env_rows.iter().position(|r| r.id == id) else { return };
        let row = self.env_rows.remove(at);
        if !row.key.is_empty() {
            self.ws.forget_var(&row.key);
        }
        self.touch(cx);
    }

    /// 存下一行的变量名；不能用就提示，已有的变量改回原来的名字。
    fn name_var(&mut self, id: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Err(problem) = self.settle_var(id, cx) else { return };
        if let Some(row) = self.env_rows.iter().find(|r| r.id == id && !r.key.is_empty()) {
            let key = row.key.clone();
            row.name.update(cx, |s, cx| s.set_value(key, window, cx));
            self.mask_var(id, window, cx);
        }
        window.push_notification(toast(notification::NotificationType::Warning, problem), cx);
    }

    /// 切换环境或退出之前，把填好的变量名都存下来。
    fn settle_vars(&mut self, cx: &mut Context<Self>) {
        let ids: Vec<usize> = self.env_rows.iter().map(|r| r.id).collect();
        for id in ids {
            self.settle_var(id, cx).ok();
        }
    }

    /// 变量名有改动就存下来，返回不能用的原因。
    fn settle_var(&mut self, id: usize, cx: &mut Context<Self>) -> Result<(), SharedString> {
        let Some(at) = self.env_rows.iter().position(|r| r.id == id) else { return Ok(()) };
        let row = &self.env_rows[at];
        let (old, name) = (row.key.clone(), row.name.read(cx).value().trim().to_string());
        if name == old {
            return Ok(());
        }
        if name.is_empty() {
            return Err(t("名称不能为空"));
        }
        if !name.chars().all(|c| c.is_ascii_alphanumeric() || "_-.".contains(c)) {
            return Err(t("变量名只能用字母、数字、点、_ 和 -"));
        }
        if self.env_rows.iter().any(|r| r.key == name) {
            return Err(t("已经有同名的变量"));
        }
        if old.is_empty() {
            // 填的值只给当前环境，其他环境先留空
            let (current, value) = (self.env_index(), row.value.read(cx).value().to_string());
            for (ix, env) in self.ws.envs.iter_mut().enumerate() {
                env.vars.insert(name.clone(), if ix == current { value.clone() } else { String::new() });
            }
        } else {
            self.ws.rename_var(&old, &name);
        }
        self.env_rows[at].key = name;
        // 文件里的顺序和界面上一样
        let rows = &self.env_rows;
        for env in &mut self.ws.envs {
            env.vars.sort_by_cached_key(|name, _| rows.iter().position(|r| r.key == *name).unwrap_or(usize::MAX));
        }
        self.touch(cx);
        Ok(())
    }

    // ---- 发送 ----

    /// 当前接口替换变量后的真实地址；`encode` 为假时保留可读的中文。
    pub fn resolved_url(endpoint: &Endpoint, vars: &Vars) -> String {
        Self::fill_url(endpoint, |text| model::substitute(text, vars))
    }

    fn fill_url(endpoint: &Endpoint, fill: impl Fn(&str) -> String) -> String {
        let mut url = fill(endpoint.url.trim());
        for p in endpoint.params.iter().filter(|p| p.on && !p.name.is_empty()) {
            url.push(if url.contains('?') { '&' } else { '?' });
            url += &format!("{}={}", escape(&fill(&p.name)), escape(&fill(&p.value)));
        }
        url
    }

    /// 组装请求；缺变量时说明缺哪个。分组的公共设置要先补上；OAuth 2.0 的令牌在发送前才加。
    pub fn build(endpoint: &Endpoint, vars: &Vars) -> Result<http::Request, String> {
        // 时间和 nonce 在一次发送里要一样，签名才对得上
        let mut vars = funcs::freeze(vars);
        let fill = |text: &str, vars: &Vars| model::problem(text, vars).map_or_else(|| Ok(model::expand(text, vars)), Err);
        // 文本请求体最先算好，请求头里可以用 {{request.body}} 签名
        let text = match endpoint.protocol {
            Protocol::Http if endpoint.takes_body() && matches!(endpoint.kind, BodyKind::Json | BodyKind::Xml | BodyKind::Text) => fill(model::without_comments(&endpoint.body).as_deref().unwrap_or(&endpoint.body), &vars)?,
            Protocol::Graphql => {
                let variables = fill(&endpoint.variables, &vars)?;
                let variables: serde_json::Value = if variables.trim().is_empty() { serde_json::json!({}) } else { serde_json::from_str(&variables).map_err(|_| "GraphQL 变量不是有效的 JSON")? };
                serde_json::json!({ "query": endpoint.body, "variables": variables }).to_string()
            }
            _ => String::new(),
        };
        vars.insert("request.body".into(), text.clone());
        let vars = &vars;
        let sub = |text: &str| fill(text, vars);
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
            AuthKind::Inherit | AuthKind::None | AuthKind::OAuth2 => {}
            AuthKind::Bearer => headers.push(("Authorization".into(), format!("Bearer {secret}"))),
            AuthKind::Basic => {
                use base64::Engine as _;
                headers.push(("Authorization".into(), format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("{name}:{secret}")))));
            }
            AuthKind::Key if name.is_empty() => return Err("API Key 还没有填请求头名称".into()),
            AuthKind::Key => headers.push((name, secret)),
        }
        let mut request = http::Request { method: endpoint.method.clone(), url: Self::fill_url(endpoint, |text| model::expand(text, vars)), headers, body: http::Body::default() };
        match endpoint.protocol {
            Protocol::Http => {
                let typed = request.headers.iter().position(|(k, _)| model::is_type(k));
                let fields = endpoint.form.iter().filter(|f| f.on && !f.name.trim().is_empty());
                let kind = if endpoint.takes_body() { endpoint.kind } else { BodyKind::None };
                let mut mime = kind.mime().map(str::to_string);
                request.body = match kind {
                    BodyKind::None => http::Body::default(),
                    BodyKind::Json | BodyKind::Xml | BodyKind::Text => text.into(),
                    BodyKind::File => {
                        let path = sub(endpoint.file.trim())?;
                        if path.is_empty() {
                            return Err("请求体还没有选择文件".into());
                        }
                        mime = Some(model::mime_of(&path).into());
                        http::Body::File(path.into())
                    }
                    BodyKind::Form => {
                        let mut pairs = vec![];
                        for f in fields {
                            if f.file {
                                return Err(format!("字段 {} 是文件，请求体类型要改成 multipart 表单", f.name));
                            }
                            pairs.push(format!("{}={}", encode_form(&sub(&f.name)?), encode_form(&sub(&f.value)?)));
                        }
                        pairs.join("&").into()
                    }
                    BodyKind::Multipart => {
                        let mut parts = vec![];
                        for f in fields {
                            let value = sub(&f.value)?;
                            if f.file && value.trim().is_empty() {
                                return Err(format!("字段 {} 还没有选择文件", f.name));
                            }
                            let mime = if f.file && f.mime.is_empty() { model::mime_of(&value).into() } else { f.mime.clone() };
                            let content = if f.file { http::Piece::File(value.into()) } else { http::Piece::Text(value) };
                            parts.push(http::Part { name: sub(&f.name)?, content, mime });
                        }
                        // 自己写了分隔符就用它，只写了类型就补上
                        let own = typed.and_then(|at| request.headers[at].1.split_once("boundary=")).map(|(_, b)| b.split(';').next().unwrap_or_default().trim().trim_matches('"').to_string());
                        let boundary = own.clone().filter(|b| !b.is_empty()).unwrap_or_else(boundary);
                        mime = Some(format!("multipart/form-data; boundary={boundary}"));
                        if let Some(at) = typed.filter(|at| own.is_none() && request.headers[*at].1.trim().to_ascii_lowercase().starts_with("multipart/")) {
                            let value = &mut request.headers[at].1;
                            *value = format!("{}; boundary={boundary}", value.trim_end_matches([';', ' ']));
                        }
                        http::Body::Form { boundary, parts }
                    }
                };
                if let (Some(mime), None) = (mime, typed) {
                    request.headers.push(("Content-Type".into(), mime));
                }
            }
            Protocol::Graphql => {
                request.method = "POST".into();
                request.body = text.into();
                if !request.headers.iter().any(|(k, _)| k.eq_ignore_ascii_case("content-type")) {
                    request.headers.push(("Content-Type".into(), "application/json".into()));
                }
            }
            Protocol::Ws => request.method = "GET".into(),
        }
        Ok(request)
    }

    /// 复制成 cURL 和生成代码用的请求，OAuth 2.0 用已经拿到的令牌。
    pub fn prepared(&self, endpoint: &Endpoint) -> Result<http::Request, String> {
        let (endpoint, vars) = (self.ws.resolve(endpoint), self.vars());
        let mut request = Self::build(&endpoint, &vars)?;
        if let Some(plan) = self.plan(&endpoint, &vars)? {
            let token = plan.saved().filter(Token::fresh).ok_or("还没有可用的令牌，先在“鉴权”里点“获取令牌”")?;
            request.headers.push(("Authorization".into(), token.header()));
        }
        Ok(request)
    }

    pub fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.current else { return };
        self.flush(cx);
        let Some(endpoint) = self.ws.get(id).cloned() else { return };
        if endpoint.protocol.is_live() {
            if self.disconnect(id) { return cx.notify() }
            return self.guard_send(true, endpoint.name.clone(), move |this, window, cx| this.toggle_stream(id, &endpoint, window, cx), window, cx);
        }
        // 还在收事件流时再点一次就是断开，收到的内容留着
        if self.disconnect(id) {
            return cx.notify();
        }
        if matches!(self.exchanges.get(&id), Some(Exchange::Sending { .. })) {
            // 等了一会儿再点就是取消：丢掉任务，结果不再回到界面
            if self.waiting(id) {
                self.exchanges.remove(&id);
                cx.notify();
            }
            return;
        }
        self.launch(id, endpoint, window, cx);
    }

    /// 是否已经等了一会儿，可以取消。
    pub fn waiting(&self, id: usize) -> bool {
        matches!(self.exchanges.get(&id), Some(Exchange::Sending { since, .. }) if since.elapsed() >= GRACE)
    }

    /// 把历史记录里的请求按当时的内容再发一次；变量用现在的值。
    pub fn resend(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((id, mut endpoint)) = self.past_visit().map(|past| (past.visit.id, past.endpoint.clone())) else { return };
        // 分组可能改过名，公共设置按现在所在的分组来
        if let Some(now) = self.ws.get(id) {
            endpoint.folder = now.folder.clone();
        }
        self.disconnect(id);
        self.launch(id, endpoint, window, cx);
    }

    fn launch(&mut self, id: usize, endpoint: Endpoint, window: &mut Window, cx: &mut Context<Self>) {
        let needs_confirmation = !automation::safe(&endpoint) || matches!(self.refresh_for(&endpoint), Ok(Some(_)));
        self.guard_send(needs_confirmation, format!("{} {}", endpoint.method, endpoint.name), move |this, window, cx| {
            this.start_request(id, endpoint.clone(), window, cx);
        }, window, cx);
    }

    fn start_request(&mut self, id: usize, endpoint: Endpoint, window: &mut Window, cx: &mut Context<Self>) {
        self.script_log.remove(&id);
        self.streams.remove(&id);
        (self.past, self.opening, self.versus) = (None, None, None);
        let work = self.execute(&endpoint, cx);
        // 这些值在钥匙串里，不能跟着历史记录写进文件
        let mut secrets: Vec<String> = self.vars().into_iter().filter(|(name, _)| model::is_secret(name)).map(|(_, value)| value).collect();
        let resolved = self.ws.resolve(&endpoint);
        secrets.extend(Some(resolved.auth.secret.clone()).filter(|s| model::is_literal_secret(s)));
        let plan = self.plan(&resolved, &self.vars()).ok().flatten();
        let env = self.env_name();
        let task = cx.spawn_in(window, async move |this, cx| {
            let result = work.await;
            if let Ok((_, _, effects)) = &result {
                secrets.extend(effects.changes.iter().filter(|(key, _)| model::is_secret(key)).map(|(_, value)| value.clone()));
            }
            secrets.extend(plan.and_then(|plan| plan.saved()).map(|token| token.access));
            this.update_in(cx, |this, window, cx| {
                let saved = this.history.add(id, this.ws.path_of(id), &env, &endpoint, result.as_ref().map(|(outcome, _, _)| outcome), &secrets);
                this.watch(saved, window, cx);
                let (exchange, feed) = match result {
                    Ok((outcome, feed, effects)) => {
                        this.apply_effects(id, &env, effects, window, cx);
                        (Exchange::Done(Box::new(outcome)), feed)
                    }
                    Err(message) => (Exchange::Failed(message), None),
                };
                if let Exchange::Done(outcome) = &exchange {
                    this.keep_extracted(&env, &outcome.extracted, window, cx);
                }
                // 等响应时标签已经关了，就不留内容
                if this.open.contains(&id) {
                    if let Some(feed) = feed {
                        let raw = feed.raw.clone();
                        this.attach(id, |emit| http::follow(feed, emit), window, cx);
                        this.time_stream(id, raw, cx);
                    }
                    this.exchanges.insert(id, exchange);
                } else {
                    this.exchanges.remove(&id);
                }
                if this.current == Some(id) {
                    this.show_response(window, cx);
                }
                cx.notify();
            })
            .ok();
        });
        let since = Instant::now();
        self.exchanges.insert(id, Exchange::Sending { since, _task: task });
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(GRACE).await;
            loop {
                let active = this.update(cx, |this, cx| {
                    if !matches!(this.exchanges.get(&id), Some(Exchange::Sending { since: start, .. }) if *start == since) {
                        return false;
                    }
                    if this.current == Some(id) && this.page == Page::Request {
                        cx.notify();
                    }
                    true
                });
                if !matches!(active, Ok(true)) { break; }
                cx.background_executor().timer(Duration::from_millis(100)).await;
            }
        })
        .detach();
        self.show_response(window, cx);
        cx.notify();
    }

    fn apply_effects(&mut self, id: usize, env: &str, effects: Effects, window: &mut Window, cx: &mut Context<Self>) {
        self.script_log.insert(id, effects.log);
        let changes: Vec<_> = effects.changes.into_iter().map(|(name, value)| {
            Extracted { rule: Extract { name, source: String::new() }, value: Some(value) }
        }).collect();
        self.keep_extracted(env, &changes, window, cx);
    }

    /// 把取到的值存进发送时的那个环境。
    fn keep_extracted(&mut self, env: &str, list: &[Extracted], window: &mut Window, cx: &mut Context<Self>) {
        let Some(env) = self.ws.envs.iter_mut().find(|e| e.name == env) else { return };
        let mut changed = false;
        for Extracted { rule, value } in list {
            if let Some(value) = value && env.vars.get(&rule.name) != Some(value) {
                env.vars.insert(rule.name.clone(), value.clone());
                changed = true;
            }
        }
        if changed {
            self.load_env_rows(window, cx);
            self.touch(cx);
        }
    }

    // ---- 历史记录 ----

    /// 等历史记录写完，出错就提示。
    fn watch(&self, saved: futures_channel::oneshot::Receiver<std::io::Result<()>>, window: &mut Window, cx: &mut Context<Self>) {
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(result @ Err(_)) = saved.await {
                this.update_in(cx, |this, window, cx| this.report(result, window, cx)).ok();
            }
        })
        .detach();
    }

    /// 正在看的历史记录；没有在看时为空。
    pub fn past_visit(&self) -> Option<&Past> {
        self.past.as_ref().filter(|past| Some(past.visit.id) == self.current)
    }

    /// 响应面板现在该显示的内容：正在看的历史记录，或者最新的一次。
    pub fn shown(&self) -> Option<&Exchange> {
        match self.past_visit() {
            Some(past) => Some(&past.content),
            None => self.exchanges.get(&self.current?),
        }
    }

    pub fn open_visit(&mut self, key: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(visit) = self.history.get(key).cloned() else { return };
        let id = visit.id;
        // 就是响应面板里最新的那次，不用当成历史来看
        let newest = self.history.visits.iter().find(|v| v.id == id).is_some_and(|v| v.key == key);
        let latest = newest && matches!(self.exchanges.get(&id), Some(Exchange::Done(_) | Exchange::Failed(_)));
        self.select(id, window, cx);
        self.opening = None;
        if latest {
            return;
        }
        if visit.size.is_none() {
            return window.push_notification(toast(notification::NotificationType::Info, t("内容占用太多，旧的已经清掉，只留下了状态")), cx);
        }
        let loaded = self.history.load(&visit, self.ws.get(id).map(|e| e.auth.secret.clone()).unwrap_or_default());
        self.opening = Some(cx.spawn_in(window, async move |this, cx| {
            let Ok(loaded) = loaded.await else { return };
            this.update_in(cx, |this, window, cx| {
                this.opening = None;
                match loaded {
                    Ok((endpoint, result)) => {
                        let content = result.map_or_else(Exchange::Failed, |outcome| Exchange::Done(Box::new(outcome)));
                        this.past = Some(Past { visit, endpoint, content });
                        this.show_response(window, cx);
                        cx.notify();
                    }
                    Err(error) => window.push_notification(toast(notification::NotificationType::Error, tf("读不出这条历史记录：{}", &[&error.to_string()])), cx),
                }
            })
            .ok();
        }));
    }

    pub fn clear_history(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.leave_past(window, cx);
        let saved = self.history.clear();
        self.watch(saved, window, cx);
        cx.notify();
    }

    /// 从历史记录回到最新的响应。
    pub fn leave_past(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.opening = None;
        if self.past.take().is_some() {
            self.versus = None;
            self.show_response(window, cx);
        }
    }

    /// 当前的网络设置。读证书可能要一点时间，所以返回一个函数，放到后台再执行。
    pub fn network(&self, endpoint: &Endpoint, cx: &App) -> impl FnOnce() -> Result<Net, String> + Send + use<> {
        let (network, project) = (self.settings.network.clone(), self.settings.project().cloned().unwrap_or_default());
        let (follow, timeout) = (!endpoint.stay, endpoint.timeout.unwrap_or(network.timeout));
        let (password, jar) = (self.prefs.proxy_password(cx), (!project.no_cookies).then(|| self.jar.clone()));
        move || {
            let route = match network.proxy {
                ProxyMode::Off => Route::Direct,
                ProxyMode::System => Route::System,
                ProxyMode::Manual => {
                    let mut proxy = Proxy::parse(&network.address)?;
                    if !network.user.is_empty() {
                        (proxy.user, proxy.password) = (network.user, password);
                    }
                    Route::Fixed(proxy, network.skip)
                }
            };
            Ok(Net { tls: net::tls(project.insecure, &project.ca)?, timeout: (timeout > 0).then(|| Duration::from_secs(timeout)), follow, route, jar })
        }
    }

    /// 在后台发送、检查断言并取值。响应是事件流时不检查，连同还没读的连接一起返回。丢掉返回值就停止接收。
    fn execute(&self, endpoint: &Endpoint, cx: &App) -> impl Future<Output = Result<(Outcome, Option<http::Feed>, Effects), String>> + use<> {
        let mut vars = self.vars();
        let hooks = self.scripts(endpoint);
        let refresh = self.refresh_for(endpoint).map(|r| r.map(|r| {
            let network = self.network(&r.login, cx);
            (r, network)
        }));
        let mut endpoint = self.ws.resolve(endpoint);
        let network = self.network(&endpoint, cx);
        let (root, vault) = (self.ws.root.clone(), self.vault.clone());
        let (mut asserts, mut extracts) = (endpoint.asserts.clone(), endpoint.extracts.clone());
        extracts.retain(|x| model::is_name(&x.name) && !x.source.trim().is_empty());
        let guard = Cancel::default();
        let stop = guard.0.clone();
        let work = cx.background_spawn(async move {
            let (hooks, refresh, net) = (hooks?, refresh?, network()?);
            let mut effects = Effects::default();
            effects.run(&hooks.before, &mut endpoint, &mut vars, None)?;
            let pending_refresh = match refresh {
                Some((config, network)) => {
                    if vars.get(&config.key).is_none_or(|s| s.trim().is_empty()) {
                        let token = config.renew(&vars, &network()?, &stop)?;
                        vars.insert(config.key.clone(), token.clone());
                        effects.changes.insert(config.key.clone(), token);
                        None
                    } else {
                        Some((config, network))
                    }
                }
                None => None,
            };
            let request = Self::build(&endpoint, &vars)?;
            let mut reply = match Plan::new(&root, &endpoint, &vars, &vault)? {
                Some(plan) => authorized(request, &plan, &net, &stop)?,
                None => http::exchange(&request, &net, &stop)?,
            };
            if let Some((config, network)) = pending_refresh
                && reply.feed.is_none() && Refresh::expired(&reply.response) {
                let token = config.renew(&vars, &network()?, &stop)?;
                vars.insert(config.key.clone(), token.clone());
                effects.changes.insert(config.key, token);
                reply = http::exchange(&Self::build(&endpoint, &vars)?, &net, &stop)?;
            }
            let http::Reply { response, feed, sent, hops } = reply;
            if feed.is_some() {
                asserts.clear();
                extracts.clear();
            }
            // 用到 JSON 路径才解析整个响应体
            let mut sources = asserts.iter().map(|a| &a.source).chain(extracts.iter().map(|x| &x.source));
            let parsed = response.body.len() <= crate::response::HANDLED && sources.any(|s| s.trim().starts_with('$'));
            let json = parsed.then(|| serde_json::from_slice(&response.body).ok()).flatten();
            let mut checks: Vec<_> = asserts.into_iter().map(|a| (a.clone(), model::check(&a, &response, json.as_ref(), &vars))).collect();
            let extracted = extracts.into_iter().map(|x| model::extract(x, &response, json.as_ref())).collect();
            if feed.is_none() && let Err(message) = effects.run(&hooks.after, &mut endpoint, &mut vars, Some(&response)) {
                effects.log.push_str(&message);
                checks.push((Assert { source: "JavaScript".into(), op: Op::Eq, expect: "OK".into() }, Checked { ok: false, got: Some(message) }));
            }
            Ok((Outcome { sent, views: crate::response::views(&response), response, checks, extracted, hops }, feed, effects))
        });
        async move {
            let _guard = guard;
            work.await
        }
    }

    fn toggle_stream(&mut self, id: usize, endpoint: &Endpoint, window: &mut Window, cx: &mut Context<Self>) {
        if self.disconnect(id) {
            return cx.notify();
        }
        let (endpoint, vars) = (&self.ws.resolve(endpoint), self.vars());
        let network = self.network(endpoint, cx);
        match Self::build(endpoint, &vars).and_then(|request| Ok((request, self.plan(endpoint, &vars)?, network()?))) {
            Ok((request, Some(plan), net)) => self.attach(id, |emit| http::live_with(request, net, move |net| Ok(plan.token(net, &http::Stop::default(), None)?.header()), emit), window, cx),
            Ok((request, None, net)) => self.attach(id, |emit| http::live(request, net, emit), window, cx),
            Err(message) => {
                self.streams.entry(id).or_default();
                self.push_message(id, Event::Closed(message), cx);
            }
        }
    }

    /// 断开长连接；本来就没连着时返回 false。
    fn disconnect(&mut self, id: usize) -> bool {
        self.streams.get_mut(&id).is_some_and(|stream| stream.live.take().is_some())
    }

    /// 把一个长连接收到的内容接到界面上；`start` 拿到回调后开始收。
    fn attach(&mut self, id: usize, start: impl FnOnce(Box<dyn FnMut(Event) -> bool + Send>) -> Live, window: &mut Window, cx: &mut Context<Self>) {
        let (tx, mut rx) = futures_channel::mpsc::unbounded();
        let stream = self.streams.entry(id).or_default();
        stream.live = Some(start(Box::new(move |event| tx.unbounded_send(event).is_ok())));
        stream.task = Some(cx.spawn_in(window, async move |this, cx| {
            while let Some(event) = rx.next().await {
                if this.update(cx, |this, cx| this.push_message(id, event, cx)).is_err() {
                    break;
                }
            }
        }));
        cx.notify();
    }

    /// 事件流还在收，耗时就接着算，隔一会儿更新一次界面。
    fn time_stream(&mut self, id: usize, raw: crate::sse::RawSse, cx: &mut Context<Self>) {
        let Some(stream) = self.streams.get_mut(&id) else { return };
        stream.raw = Some(raw);
        stream.since = Some(Instant::now());
        // 刚记下的就是这一次
        stream.visit = self.history.visits.first().map(|v| v.key);
        stream.timer = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(500)).await;
                let going = this.update(cx, |this, cx| {
                    this.lap_stream(id);
                    if this.current == Some(id) {
                        cx.notify();
                    }
                });
                if going.is_err() {
                    break;
                }
            }
        }));
    }

    /// 把收事件用掉的时间算进这次请求的“下载”。
    fn lap_stream(&mut self, id: usize) {
        let Some(took) = self.streams.get(&id).and_then(|s| s.since).map(|since| since.elapsed()) else { return };
        if let Some(Exchange::Done(outcome)) = self.exchanges.get_mut(&id) {
            let timing = &mut outcome.response.timing;
            timing.retain(|(phase, _)| *phase != Phase::Download);
            timing.push((Phase::Download, took));
        }
    }

    fn push_message(&mut self, id: usize, event: Event, cx: &mut Context<Self>) {
        if matches!(event, Event::Closed(_)) {
            self.lap_stream(id);
            if let Some(stream) = self.streams.get_mut(&id) {
                (stream.since, stream.timer) = (None, None);
                if let (Some(key), Some(Exchange::Done(outcome))) = (stream.visit.take(), self.exchanges.get(&id)) {
                    drop(self.history.retime(key, outcome.response.timing.clone()));
                }
            }
        }
        self.next += 1;
        let key = self.next;
        let Some(stream) = self.streams.get_mut(&id) else { return };
        match event {
            Event::Open => stream.connected = true,
            Event::Closed(_) => (stream.connected, stream.live) = (false, None),
            _ => {}
        }
        stream.messages.push(Message { id: key, event, at: clock("%H:%M:%S"), open: false, raw: false, json: false, big: [None, None] });
        // 条数和总大小都有上限，超过就从最早的丢起；最新一条总是留着
        let mut size: usize = stream.messages.iter().map(|m| m.event.size()).sum();
        let mut extra = 0;
        while extra + 1 < stream.messages.len() && (stream.messages.len() - extra > 500 || size > http::MAX_EVENTS) {
            size -= stream.messages[extra].event.size();
            extra += 1;
        }
        stream.messages.drain(..extra);
        if stream.near_bottom() {
            stream.scroll.scroll_to_bottom();
            stream.unread = 0;
        } else if matches!(stream.messages.last().map(|m| &m.event), Some(Event::In(..))) {
            stream.unread += 1;
        }
        if self.current == Some(id) {
            cx.notify();
        }
    }

    pub fn did_copy(&self, kind: &'static str, key: usize) -> bool {
        self.copied.as_ref().is_some_and(|(id, name, item, _)| Some(*id) == self.current && *name == kind && *item == key)
    }

    pub fn copy_inline(&mut self, kind: &'static str, key: usize, text: String, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        let reset = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(1500)).await;
            this.update(cx, |this, cx| {
                this.copied = None;
                cx.notify();
            }).ok();
        });
        self.copied = Some((self.current.unwrap_or_default(), kind, key, reset));
        cx.notify();
    }

    pub fn copy(&self, text: String, done: &'static str, window: &mut Window, cx: &mut App) {
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        window.push_notification(toast(notification::NotificationType::Success, t(done)), cx);
    }

    // ---- 批量测试 ----

    /// 有断言或者取值的接口。要用到别的接口取出来的变量时，排到那个接口后面。
    pub fn testable(&self) -> Vec<(usize, &Endpoint)> {
        let list: Vec<(usize, &Endpoint)> = self.ws.endpoints.iter().map(|e| (e.id, &e.endpoint)).filter(|(_, e)| !e.protocol.is_live() && !(e.asserts.is_empty() && e.extracts.is_empty() && e.after.trim().is_empty())).collect();
        if list.iter().all(|(_, e)| e.extracts.is_empty()) {
            return list;
        }
        fn place(at: usize, needs: &[Vec<usize>], seen: &mut Vec<bool>, order: &mut Vec<usize>) {
            // 互相依赖的，按原来的顺序
            if !std::mem::replace(&mut seen[at], true) {
                needs[at].iter().for_each(|&n| place(n, needs, seen, order));
                order.push(at);
            }
        }
        let needs: Vec<Vec<usize>> = list
            .iter()
            .map(|(id, e)| {
                // 分组的公共设置里用到的变量也算
                let e = self.ws.resolve(e);
                let text = model::to_toml(&e) + &e.auth.secret;
                let source = |(_, (other, e)): &(usize, &(usize, &Endpoint))| other != id && e.extracts.iter().any(|x| model::mentions(&text, &x.name));
                list.iter().enumerate().filter(source).map(|(at, _)| at).collect()
            })
            .collect();
        let (mut seen, mut order) = (vec![false; list.len()], vec![]);
        (0..list.len()).for_each(|at| place(at, &needs, &mut seen, &mut order));
        order.into_iter().map(|at| list[at]).collect()
    }

    /// 这次要测试的：在选定的分组里，没有取消勾选的。
    pub fn scoped(&self) -> Vec<(usize, &Endpoint)> {
        let inside = |folder: &str| self.runner.scope.as_deref().is_none_or(|scope| folder.strip_prefix(scope).is_some_and(|rest| rest.is_empty() || rest.starts_with('/')));
        self.testable().into_iter().filter(|(_, e)| inside(&e.folder)).collect()
    }

    /// 依次运行；`failed` 表示只重跑上次没通过的。
    pub fn run_tests(&mut self, failed: bool, window: &mut Window, cx: &mut Context<Self>) {
        // 运行中再点就是停止
        if self.runner.task.take().is_some() {
            self.runner.now = None;
            return cx.notify();
        }
        self.flush(cx);
        let broken = |id: &usize| self.runner.results.get(id).is_some_and(|r| r.problem.is_some());
        let ids: Vec<usize> = self.scoped().into_iter().map(|(id, _)| id).filter(|id| !self.runner.skip.contains(id) && (!failed || broken(id))).collect();
        let dangerous = ids.iter().filter_map(|id| self.ws.get(*id)).any(|e| !automation::safe(e) || matches!(self.refresh_for(e), Ok(Some(_))));
        self.guard_send(dangerous, format!("{} · {}", t("批量测试"), ids.len()), move |this, window, cx| {
            this.start_batch(ids.clone(), failed, window, cx);
        }, window, cx);
    }

    fn start_batch(&mut self, ids: Vec<usize>, failed: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.runner.results.retain(|id, _| failed && !ids.contains(id));
        let (env, retries) = (self.env_name(), self.settings.retries);
        let safety = self.safety();
        let requests: Vec<_> = ids.into_iter().filter_map(|id| self.ws.get(id).cloned().map(|e| (id, e))).collect();
        self.runner.task = Some(cx.spawn_in(window, async move |this, cx| {
            for (id, endpoint) in requests {
                for retried in 0..=retries {
                    let Ok(Some(work)) = this.update(cx, |this, cx| {
                        this.runner.now = Some(id);
                        cx.notify();
                        (this.env_name() == env && this.safety() == safety).then(|| this.execute(&endpoint, cx))
                    }) else {
                        break;
                    };
                    let result = work.await;
                    let passed = this.update_in(cx, |this, window, cx| {
                        let result = result.and_then(|(outcome, feed, effects)| {
                            if feed.is_some() { return Err("返回的是事件流，批量测试暂不支持".into()) }
                            this.apply_effects(id, &env, effects, window, cx);
                            Ok(outcome)
                        });
                        if let Ok(outcome) = &result {
                            this.keep_extracted(&env, &outcome.extracted, window, cx);
                        }
                        let result = RunResult { retried, ..summarize(result) };
                        let passed = result.problem.is_none();
                        this.runner.results.insert(id, result);
                        cx.notify();
                        passed
                    });
                    if passed.unwrap_or(true) || retried == retries {
                        break;
                    }
                    cx.background_executor().timer(Duration::from_secs(1)).await;
                }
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

/// 表格里填了内容的行。
pub fn pairs(rows: &[Row], cx: &App) -> Vec<Pair> {
    let text = |state: &Entity<InputState>| state.read(cx).value().to_string();
    rows.iter().map(|r| Pair { on: r.on, name: text(&r.name), value: text(&r.value) }).filter(|p| !p.name.is_empty() || !p.value.is_empty()).collect()
}

/// 带上 OAuth 2.0 的令牌再发；存着的令牌被拒绝了，就换一个新的再试一次。
fn authorized(mut request: http::Request, plan: &Plan, net: &Net, stop: &http::Stop) -> Result<http::Reply, String> {
    let saved = plan.saved().map(|t| t.access);
    let token = plan.token(net, stop, None)?;
    request.headers.push(("Authorization".into(), token.header()));
    let reply = http::exchange(&request, net, stop)?;
    if reply.response.status != 401 || saved.as_ref() != Some(&token.access) {
        return Ok(reply);
    }
    let Ok(token) = plan.token(net, stop, Some(&token.access)) else { return Ok(reply) };
    request.headers.pop();
    request.headers.push(("Authorization".into(), token.header()));
    http::exchange(&request, net, stop)
}

/// 丢掉它就通知后台停止接收。
#[derive(Default)]
struct Cancel(Arc<http::Stop>);

impl Drop for Cancel {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

fn summarize(result: Result<Outcome, String>) -> RunResult {
    match result {
        Ok(outcome) => {
            let failed = outcome.checks.iter().find(|(_, c)| !c.ok).map(|(a, c)| describe(a, c));
            let missed = outcome.extracted.iter().find(|x| x.value.is_none()).map(|x| format!("取不到 {}，变量 {} 没有更新", x.rule.source, x.rule.name));
            let passed = outcome.checks.iter().filter(|(_, c)| c.ok).count() + outcome.extracted.iter().filter(|x| x.value.is_some()).count();
            RunResult { total: outcome.response.total(), problem: failed.or(missed), passed, count: outcome.checks.len() + outcome.extracted.len(), retried: 0 }
        }
        Err(message) => RunResult { total: Duration::ZERO, problem: Some(message), passed: 0, count: 0, retried: 0 },
    }
}

fn describe(assert: &Assert, checked: &Checked) -> String {
    let got = checked.got.as_deref().map_or_else(|| "没有这个值".to_string(), |g| g.chars().take(60).collect());
    match assert.op {
        Op::Exists => format!("{} 应该存在", assert.source),
        Op::Absent => format!("{} 不应该存在", assert.source),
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

/// urlencoded 表单里的转义，中文也要编码。
pub fn encode_form(text: &str) -> String {
    text.bytes().fold(String::new(), |mut out, b| {
        if b.is_ascii_alphanumeric() || b"-_.*".contains(&b) { out.push(b as char) } else { out.push_str(&format!("%{b:02X}")) }
        out
    })
}

/// multipart 表单的分隔符，每次都不一样，免得和内容撞上。
fn boundary() -> String {
    use std::hash::{BuildHasher as _, Hasher as _};
    format!("----Roundtrip{:016x}", std::hash::RandomState::new().build_hasher().finish())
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

    #[test]
    fn signatures_cover_what_is_sent() {
        let vars = Vars::from([("key".into(), "k".into())]);
        let e = Endpoint {
            method: "POST".into(),
            url: "http://a/{{nonce}}".into(),
            headers: vec![Pair::new("X-Time", "{{time.unix_ms}}"), Pair::new("X-Nonce", "{{nonce}}"), Pair::new("X-Sign", "{{hmac.sha256(key, request.body, nonce)}}")],
            kind: BodyKind::Json,
            body: "{\"t\": {{time.unix_ms}}} // 注释".into(),
            ..Default::default()
        };
        let r = Roundtrip::build(&e, &vars).unwrap();
        let header = |name: &str| r.headers.iter().find(|(k, _)| k == name).unwrap().1.clone();
        assert_eq!(r.url, format!("http://a/{}", header("X-Nonce")));
        assert_eq!(serde_json::from_str::<serde_json::Value>(&r.body).unwrap()["t"].to_string(), header("X-Time"));
        let expected = Vars::from([("body".into(), r.body.to_string()), ("nonce".into(), header("X-Nonce"))]);
        assert_eq!(header("X-Sign"), model::expand("{{hmac.sha256('k', body, nonce)}}", &expected));
        assert!(Roundtrip::build(&e, &Vars::new()).unwrap_err().contains("{{key}}"));
    }

    /// 存着的令牌被拒绝时换一个新的再发，只重试一次。
    #[test]
    fn rejected_tokens_are_renewed_once() {
        let token = |name: &str| (200, format!("{{\"access_token\":\"{name}\",\"expires_in\":3600}}"));
        let refused = || (401, "{}".to_string());
        let (tokens, _asked) = crate::demo::script(vec![token("one"), token("two"), token("three")]);
        let (api, seen) = crate::demo::script(vec![refused(), (200, "{}".into()), refused(), refused()]);
        let mut e = Endpoint::default();
        e.auth = Auth { kind: AuthKind::OAuth2, name: "app".into(), secret: "s".into() };
        e.oauth.token_url = tokens;
        let plan = Plan::new(std::path::Path::new("/test"), &e, &Vars::new(), &oauth::Vault::memory()).unwrap().unwrap();
        let (net, stop) = (Net::from(http::tls_config()), http::Stop::default());
        plan.token(&net, &stop, None).unwrap();
        let send = || authorized(http::Request { method: "GET".into(), url: api.clone(), ..Default::default() }, &plan, &net, &stop).unwrap().response.status;
        assert_eq!((send(), send()), (200, 401));
        let used: Vec<String> = seen.iter().map(|r| r.lines().find_map(|l| l.strip_prefix("Authorization: ")).unwrap().to_string()).collect();
        assert_eq!(used, ["Bearer one", "Bearer two", "Bearer two", "Bearer three"]);
    }
}
