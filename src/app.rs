//! 視窗、分頁與側欄。

use std::{
    borrow::Cow,
    collections::HashSet,
    sync::Arc,
    time::{Duration, Instant},
};

use gpui_kit::{
    assets::{Assets, IconName, icon_assets},
    base::input::{InputEvent, InputState},
    component::{
        ActiveTheme, Icon, Sizable, WindowExt,
        button::{Button, ButtonVariants},
        h_flex,
        input::Input,
        menu::{ContextMenuExt, PopupMenuItem},
        notification::Notification,
        tooltip::Tooltip,
        v_flex,
    },
    prelude::FluentBuilder,
    *,
};

use crate::{
    backend::*,
    dialogs::*,
    engine::*,
    icons, ime,
    local::{LocalBackend, default_shell},
    model::{Host, HostKind, LabelColor},
    paths,
    reconnect::Reconnect,
    settings::{Settings, UrlAction},
    shared::{Shared, apply_theme},
    ssh::SshBackend,
    stats,
    store::VaultState,
    tree::{self, Row},
    view::{TerminalView, ViewEvent},
};

gpui_kit::actions!(
    terminal_manager,
    [
        NewTab, CloseTab, Find, Copy, Paste, PageUp, PageDown, ZoomIn, ZoomOut, ZoomReset,
        ToggleSidebar, OpenSettings, Quit,
    ]
);

icon_assets!(ExtraIcons, [KeyRound, Server, FolderPlus, Pencil, Trash, Lock, RotateCcw, Unplug, X]);

/// 元件預設圖示加上本程式另外用到的圖示。
struct AppAssets;

impl AssetSource for AppAssets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        match ExtraIcons.load(path)? {
            Some(icon) => Ok(Some(icon)),
            None => Assets.load(path),
        }
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        let mut all = ExtraIcons.list(path)?;
        all.extend(Assets.list(path)?);
        Ok(all)
    }
}

pub fn run() {
    paths::install_crash_log();
    stats::start();
    gpui_kit::application().with_assets(AppAssets).run(|cx| {
        gpui_kit::init(cx);
        gpui_kit::component::set_locale("zh-TW");
        icons::install(cx);
        bind_keys(cx);
        cx.on_action(|_: &Quit, cx| cx.quit());
        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();

        let options = WindowOptions {
            titlebar: Some(TitlebarOptions {
                title: Some("Terminal Manager".into()),
                ..Default::default()
            }),
            window_bounds: Some(WindowBounds::centered(None, size(px(1200.0), px(760.0)), cx)),
            window_min_size: Some(size(px(560.0), px(360.0))),
            ..Default::default()
        };
        gpui_kit::open_window(options, cx, |window, cx| cx.new(|cx| Workspace::new(window, cx)))
            .detach_and_log_err(cx);
        cx.activate(true);
    });
}

/// 提示文字中的快速鍵，依平台顯示 Cmd 或 Ctrl。
macro_rules! tip {
    ($label:literal, $key:literal) => {
        if cfg!(target_os = "macos") {
            concat!($label, "（Cmd+", $key, "）")
        } else {
            concat!($label, "（Ctrl+", $key, "）")
        }
    };
}

fn bind_keys(cx: &mut App) {
    const APP: Option<&str> = Some("Workspace");
    const TERMINAL: Option<&str> = Some("Terminal");
    cx.bind_keys([
        KeyBinding::new("ctrl-t", NewTab, APP),
        KeyBinding::new("ctrl-w", CloseTab, APP),
        KeyBinding::new("ctrl-f", Find, APP),
        KeyBinding::new("ctrl-shift-c", Copy, TERMINAL),
        KeyBinding::new("ctrl-shift-v", Paste, TERMINAL),
        KeyBinding::new("shift-pageup", PageUp, TERMINAL),
        KeyBinding::new("shift-pagedown", PageDown, TERMINAL),
        KeyBinding::new("ctrl-=", ZoomIn, APP),
        KeyBinding::new("ctrl-+", ZoomIn, APP),
        KeyBinding::new("ctrl-shift-=", ZoomIn, APP),
        KeyBinding::new("ctrl--", ZoomOut, APP),
        KeyBinding::new("ctrl-0", ZoomReset, APP),
        KeyBinding::new("ctrl-shift-b", ToggleSidebar, APP),
        KeyBinding::new("ctrl-,", OpenSettings, APP),
    ]);
    #[cfg(target_os = "macos")]
    cx.bind_keys([
        KeyBinding::new("cmd-t", NewTab, APP),
        KeyBinding::new("cmd-w", CloseTab, APP),
        KeyBinding::new("cmd-f", Find, APP),
        KeyBinding::new("cmd-=", ZoomIn, APP),
        KeyBinding::new("cmd-+", ZoomIn, APP),
        KeyBinding::new("cmd-shift-=", ZoomIn, APP),
        KeyBinding::new("cmd--", ZoomOut, APP),
        KeyBinding::new("cmd-0", ZoomReset, APP),
        KeyBinding::new("cmd-c", Copy, TERMINAL),
        KeyBinding::new("cmd-v", Paste, TERMINAL),
        KeyBinding::new("cmd-,", OpenSettings, APP),
        KeyBinding::new("cmd-q", Quit, None),
    ]);
}

#[derive(Clone, Debug, PartialEq)]
enum Status {
    Connecting,
    Connected,
    /// 本機 shell 已結束。
    Ended,
    Disconnected { why: String, retry_at: Option<Instant> },
}

struct Tab {
    id: u64,
    title: String,
    /// 由哪一台保存的主機開啟。
    host: Option<String>,
    is_ssh: bool,
    view: Entity<TerminalView>,
    status: Status,
    reconnect: Reconnect,
    /// 倒數中的自動重連；丟棄即取消。
    retry: Option<Task<()>>,
    _events: Task<()>,
    _view_events: Subscription,
    _blur: Subscription,
}

impl Tab {
    fn terminal<'a>(&self, cx: &'a App) -> &'a Arc<Terminal> {
        &self.view.read(cx).terminal
    }
}

/// 拖曳中的分頁或主機。
struct DragTab(u64);
struct DragHost(String);

struct DragLabel(SharedString);

impl Render for DragLabel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .px_3()
            .py_1()
            .rounded(cx.theme().radius)
            .border_1()
            .border_color(cx.theme().border)
            .bg(cx.theme().popover)
            .text_color(cx.theme().foreground)
            .text_sm()
            .child(self.0.clone())
    }
}

pub struct Workspace {
    shared: Entity<Shared>,
    /// 上次套用的設定，用來判斷哪些需要更新。
    applied: Settings,
    tabs: Vec<Tab>,
    active: usize,
    next_id: u64,
    search: Entity<InputState>,
    collapsed: HashSet<String>,
    tab_scroll: ScrollHandle,
    focus: FocusHandle,
}

impl Workspace {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let shared = cx.new(|cx| Shared::load(cx));
        let applied = shared.read(cx).settings.clone();
        apply_theme(&applied, window, cx);
        cx.observe_in(&shared, window, |w, _, window, cx| w.apply_settings(window, cx)).detach();
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("搜尋主機"));
        cx.subscribe(&search, |_, _, event, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        })
        .detach();

        let mut workspace = Self {
            shared,
            applied,
            tabs: Vec::new(),
            active: 0,
            next_id: 1,
            search,
            collapsed: HashSet::new(),
            tab_scroll: ScrollHandle::new(),
            focus: cx.focus_handle(),
        };
        workspace.open_local(None, None, window, cx);
        if workspace.shared.read(cx).store.vault_state() == VaultState::Locked {
            cx.defer_in(window, |w, window, cx| w.ask_master(None, window, cx));
        }
        workspace
    }

    fn ask_master(&self, then: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        MasterForm::open(Master::Unlock, then, &self.shared, cx.weak_entity(), window, cx);
    }

    fn apply_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let settings = self.shared.read(cx).settings.clone();
        if settings != self.applied {
            if settings.theme != self.applied.theme || settings.ui_scale != self.applied.ui_scale {
                apply_theme(&settings, window, cx);
            }
            let options = Options::from(&settings);
            for tab in &self.tabs {
                tab.terminal(cx).set_options(options);
                tab.view.update(cx, |_, cx| cx.notify());
            }
            self.applied = settings;
        }
        cx.notify();
    }

    fn change_settings(
        &mut self,
        change: impl FnOnce(&mut Settings),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let saved = self.shared.update(cx, |s, cx| {
            change(&mut s.settings);
            s.settings = std::mem::take(&mut s.settings).clamped();
            cx.notify();
            s.save_settings()
        });
        if let Err(e) = saved {
            notify_error(format!("無法儲存設定：{e:#}"), window, cx);
        }
    }

    // ---- 分頁 ----

    fn active_view(&self) -> Option<&Entity<TerminalView>> {
        self.tabs.get(self.active).map(|t| &t.view)
    }

    fn add_tab(
        &mut self,
        title: String,
        host: Option<String>,
        is_ssh: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        // 沿用目前分頁的大小，避免 shell 啟動後又立刻重新排版。
        let size = self
            .tabs
            .get(self.active)
            .map_or(crate::backend::Size { cols: 100, rows: 30 }, |t| t.terminal(cx).size());
        let (terminal, signals) = Terminal::new(Options::from(&self.shared.read(cx).settings), size);
        let (shared, view_host) = (self.shared.clone(), host.clone());
        let view = cx.new(|cx| {
            TerminalView::new(terminal, signals.wake, view_host, shared, window, cx)
        });
        let events = signals.events;
        let events = cx.spawn_in(window, async move |workspace, cx| {
            while let Ok(event) = events.recv().await {
                let handled = workspace
                    .update_in(cx, |w, window, cx| w.engine_event(id, event, window, cx));
                if handled.is_err() {
                    return;
                }
            }
        });
        let view_events = cx.subscribe_in(&view, window, |w, _, event, window, cx| {
            let ViewEvent::OpenUrl(url) = event;
            w.open_url(url.clone(), window, cx);
        });
        let focus = view.read(cx).focus.clone();
        let blur = cx.on_blur(&focus, window, |_, window, _| ime::set_password_input(window, false));
        self.tabs.push(Tab {
            id,
            title,
            host,
            is_ssh,
            view,
            status: Status::Connecting,
            reconnect: Reconnect::default(),
            retry: None,
            _events: events,
            _view_events: view_events,
            _blur: blur,
        });
        self.activate(self.tabs.len() - 1, window, cx);
        id
    }

    fn activate(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.active = index.min(self.tabs.len().saturating_sub(1));
        self.tab_scroll.scroll_to_item(self.active);
        self.focus_terminal(window, cx);
        cx.notify();
    }

    fn focus_terminal(&self, window: &mut Window, cx: &mut Context<Self>) {
        match self.active_view() {
            Some(view) => view.read(cx).focus.clone().focus(window, cx),
            None => self.focus.focus(window, cx),
        }
    }

    fn index_of(&self, id: u64) -> Option<usize> {
        self.tabs.iter().position(|t| t.id == id)
    }

    fn close_tab(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(index) = self.index_of(id) else { return };
        let tab = self.tabs.remove(index);
        tab.terminal(cx).detach();
        if index < self.active || self.active >= self.tabs.len() {
            self.active = self.active.saturating_sub(1);
        }
        // 對話框開啟時不搶走焦點。
        if !window.has_active_dialog(cx) {
            self.focus_terminal(window, cx);
        }
        cx.notify();
    }

    fn move_tab(&mut self, id: u64, to: usize, cx: &mut Context<Self>) {
        let Some(from) = self.index_of(id) else { return };
        let active = self.tabs[self.active].id;
        let tab = self.tabs.remove(from);
        self.tabs.insert(to.min(self.tabs.len()), tab);
        self.active = self.index_of(active).unwrap_or(0);
        cx.notify();
    }

    fn open_local(
        &mut self,
        host: Option<String>,
        shell: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let title = host.clone().unwrap_or_else(|| {
            let shell = default_shell();
            match shell.file_stem().and_then(|s| s.to_str()) {
                Some("pwsh" | "powershell") => "PowerShell".into(),
                Some(name) => name.to_owned(),
                None => "本機".into(),
            }
        });
        let id = self.add_tab(title, host, false, window, cx);
        let Some(tab) = self.index_of(id).map(|i| &mut self.tabs[i]) else { return };
        let terminal = tab.view.read(cx).terminal.clone();
        match LocalBackend::spawn(shell.as_deref(), terminal.size()) {
            Ok(backend) => terminal.attach(Box::new(backend), false),
            Err(e) => {
                terminal.print(&format!("\x1b[31m{e:#}\x1b[0m\r\n"));
                tab.status = Status::Ended;
            },
        }
    }

    pub fn open_host(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(host) = self.shared.read(cx).store.data.host(name).cloned() else { return };
        match host.kind {
            HostKind::Local => self.open_local(Some(host.name), host.shell, window, cx),
            HostKind::Ssh => {
                if self.shared.read(cx).store.vault_state() == VaultState::Locked {
                    self.ask_master(Some(host.name), window, cx);
                    return;
                }
                // 設定有誤時不開分頁，直接說明原因。
                if let Err(e) = self.shared.read(cx).store.resolve(name) {
                    notify_error(e, window, cx);
                    return;
                }
                let id = self.add_tab(host.name.clone(), Some(host.name), true, window, cx);
                self.connect(id, cx);
            },
        }
    }

    fn connect(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some(index) = self.index_of(id) else { return };
        let tab = &self.tabs[index];
        let name = tab.host.clone().unwrap_or_default();
        let terminal = tab.terminal(cx).clone();
        let store = &self.shared.read(cx).store;
        let backend = store.resolve(&name).and_then(|chain| {
            let forwards = store.data.host(&name).map(|h| h.forwards.clone()).unwrap_or_default();
            SshBackend::connect(chain, forwards, terminal.size()).map_err(|e| format!("{e:#}"))
        });
        let tab = &mut self.tabs[index];
        tab.retry = None;
        match backend {
            Ok(backend) => {
                tab.status = Status::Connecting;
                terminal.attach(Box::new(backend), true);
            },
            Err(why) => {
                terminal.print(&format!("\x1b[31m{why}\x1b[0m\r\n"));
                tab.status = Status::Disconnected { why, retry_at: None };
            },
        }
        cx.notify();
    }

    fn reconnect(&mut self, id: u64, manual: bool, cx: &mut Context<Self>) {
        let Some(index) = self.index_of(id) else { return };
        let tab = &mut self.tabs[index];
        if manual {
            tab.reconnect.restart();
        }
        let attempt = tab.reconnect.begin();
        let terminal = tab.view.read(cx).terminal.clone();
        terminal.print(&format!("\x1b[33m── 第 {attempt} 次重新連線 ──\x1b[0m\r\n"));
        self.connect(id, cx);
    }

    fn engine_event(
        &mut self,
        id: u64,
        event: EngineEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self.index_of(id) else { return };
        let auto = self.shared.read(cx).settings.auto_reconnect;
        let tab = &mut self.tabs[index];
        match event {
            EngineEvent::Backend(BackendEvent::Connected) => {
                tab.reconnect.connected();
                tab.status = Status::Connected;
            },
            EngineEvent::Backend(BackendEvent::NewHostKey { address, fingerprint }) => {
                let saved =
                    self.shared.update(cx, |s, _| s.store.remember_fingerprint(&address, &fingerprint));
                let note = match saved {
                    Ok(()) => Notification::info(fingerprint)
                        .title(format!("第一次連線，已記住 {address} 的指紋")),
                    Err(e) => Notification::error(format!("{e:#}"))
                        .title(format!("無法記住 {address} 的指紋")),
                };
                window.push_notification(note, cx);
            },
            EngineEvent::Exited(_) if !tab.is_ssh => tab.status = Status::Ended,
            EngineEvent::Exited(Exit::Clean) => self.close_tab(id, window, cx),
            EngineEvent::Exited(exit) => {
                let delay = tab.reconnect.after_exit(&exit, auto);
                let why = match exit {
                    Exit::Lost(why) | Exit::Failed { why, .. } => why,
                    Exit::Clean => String::new(),
                };
                tab.status =
                    Status::Disconnected { why, retry_at: delay.map(|d| Instant::now() + d) };
                tab.retry = delay.map(|_| Self::countdown(id, cx));
            },
        }
        cx.notify();
    }

    /// 更新倒數，時間到就重新連線。
    fn countdown(id: u64, cx: &mut Context<Self>) -> Task<()> {
        cx.spawn(async move |workspace, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(200)).await;
                let waiting = workspace.update(cx, |w, cx| {
                    cx.notify();
                    let auto = w.shared.read(cx).settings.auto_reconnect;
                    let Some(tab) = w.index_of(id).map(|i| &mut w.tabs[i]) else { return false };
                    let Status::Disconnected { retry_at, .. } = &mut tab.status else { return false };
                    if !auto {
                        *retry_at = None;
                    }
                    let Some(at) = *retry_at else { return false };
                    if at > Instant::now() {
                        return true;
                    }
                    // 重新連線會丟棄這個工作，所以排到這次更新之後。
                    let this = cx.weak_entity();
                    cx.defer(move |cx| {
                        let _ = this.update(cx, |w, cx| w.reconnect(id, false, cx));
                    });
                    false
                });
                if !matches!(waiting, Ok(true)) {
                    return;
                }
            }
        })
    }

    /// 主機改名後，已開啟的分頁一併更新。
    pub fn host_renamed(&mut self, old: &str, new: &str, cx: &mut Context<Self>) {
        for tab in &mut self.tabs {
            if tab.host.as_deref() == Some(old) {
                tab.host = Some(new.to_owned());
                tab.title = new.to_owned();
                tab.view.update(cx, |view, _| view.host = Some(new.to_owned()));
            }
        }
        cx.notify();
    }

    fn open_url(&mut self, url: String, window: &mut Window, cx: &mut Context<Self>) {
        match self.shared.read(cx).settings.url_action {
            UrlAction::Disabled => {},
            UrlAction::Open => cx.open_url(&url),
            UrlAction::Ask => {
                let target = url.clone();
                confirm(
                    "在瀏覽器開啟這個網址？",
                    url,
                    "開啟",
                    false,
                    move |_, cx| cx.open_url(&target),
                    window,
                    cx,
                );
            },
        }
    }

    // ---- 側欄 ----

    fn toggle_sidebar(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.change_settings(|s| s.sidebar_collapsed = !s.sidebar_collapsed, window, cx);
        self.focus_terminal(window, cx);
    }

    fn edit_host(
        &self,
        original: Option<Host>,
        folder: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        HostForm::open(original, folder, &self.shared, cx.weak_entity(), window, cx);
    }

    fn move_host(
        &mut self,
        name: &str,
        folder: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let moved = self.shared.update(cx, |s, cx| {
            cx.notify();
            s.store.move_host(name, folder)
        });
        if let Err(e) = moved {
            notify_error(format!("{e:#}"), window, cx);
        }
    }

    fn delete(
        &self,
        title: String,
        message: &'static str,
        action: impl Fn(&mut Shared) -> anyhow::Result<()> + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let shared = self.shared.clone();
        confirm(
            title,
            message,
            "刪除",
            true,
            move |window, cx| {
                let result = shared.update(cx, |s, cx| {
                    cx.notify();
                    action(s)
                });
                if let Err(e) = result {
                    notify_error(format!("{e:#}"), window, cx);
                }
            },
            window,
            cx,
        );
    }

    fn render_sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let shared = self.shared.read(cx);
        let query = self.search.read(cx).value();
        let rows = tree::rows(&shared.store, &query, &self.collapsed);
        let read_error = shared.store.read_error.clone();
        let has_hosts = !shared.store.data.hosts.is_empty();
        let empty = match (rows.is_empty(), has_hosts || !query.trim().is_empty()) {
            (false, _) => None,
            (true, true) => Some("沒有符合的主機"),
            (true, false) => Some("還沒有主機。按上方的「＋」新增，之後點一下就能連線。"),
        };
        let rows: Vec<AnyElement> = rows
            .into_iter()
            .map(|row| match row {
                Row::Folder { path, depth, open } => {
                    self.render_folder(path, depth, open, cx).into_any_element()
                },
                Row::Host { host, depth } => self.render_host(*host, depth, cx).into_any_element(),
            })
            .collect();

        v_flex()
            .w(rems(15.0))
            .h_full()
            .flex_none()
            .bg(cx.theme().sidebar)
            .border_r_1()
            .border_color(cx.theme().sidebar_border)
            .child(
                h_flex()
                    .p_2()
                    .gap_1()
                    .child(
                        icon_button("collapse", IconName::PanelLeftClose, "收合側欄（Ctrl+Shift+B）")
                            .on_click(cx.listener(|w, _, window, cx| w.toggle_sidebar(window, cx))),
                    )
                    .child(
                        div().flex_1().min_w_0().child(
                            Input::new(&self.search)
                                .small()
                                .cleanable(true)
                                .prefix(Icon::new(IconName::Search).small()),
                        ),
                    )
                    .child(icon_button("new-host", IconName::Plus, "新增主機").on_click(
                        cx.listener(|w, _, window, cx| w.edit_host(None, "", window, cx)),
                    ))
                    .child(icon_button("new-folder", IconName::FolderPlus, "新增資料夾").on_click(
                        cx.listener(|w, _, window, cx| {
                            FolderForm::open("", &w.shared, window, cx);
                        }),
                    )),
            )
            .children(read_error.map(|e| {
                h_flex()
                    .mx_2()
                    .mb_2()
                    .p_2()
                    .gap_2()
                    .items_start()
                    .rounded(cx.theme().radius)
                    .bg(cx.theme().muted)
                    .text_xs()
                    .child(Icon::new(IconName::TriangleAlert).small().text_color(cx.theme().warning))
                    .child(div().flex_1().min_w_0().child(e))
            }))
            .child(
                v_flex()
                    .id("hosts")
                    .flex_1()
                    .min_h_0()
                    .px_1()
                    .overflow_y_scroll()
                    .drag_over::<DragHost>(|s, _, _, cx| s.bg(cx.theme().muted))
                    .on_drop(cx.listener(|w, drag: &DragHost, window, cx| {
                        w.move_host(&drag.0, "", window, cx);
                    }))
                    .children(rows)
                    .children(empty.map(|text| {
                        div()
                            .px_2()
                            .py_3()
                            .text_sm()
                            .text_color(cx.theme().muted_foreground)
                            .child(text)
                    })),
            )
            .child(
                h_flex()
                    .p_1()
                    .gap_1()
                    .border_t_1()
                    .border_color(cx.theme().sidebar_border)
                    .child(
                        div()
                            .flex_1()
                            .px_2()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child(concat!("v", env!("CARGO_PKG_VERSION"))),
                    )
                    .child(
                        icon_button("credentials", IconName::KeyRound, "管理認證").label("認證").on_click(
                            cx.listener(|w, _, window, cx| {
                                CredentialList::open(&w.shared, cx.weak_entity(), window, cx);
                            }),
                        ),
                    )
                    .child(
                        icon_button("settings", IconName::Settings, tip!("設定", ","))
                            .label("設定")
                            .on_click(cx.listener(|w, _, window, cx| w.open_settings(window, cx))),
                    ),
            )
    }

    fn render_folder(
        &self,
        path: String,
        depth: usize,
        open: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let name = path.rsplit('/').next().unwrap_or(&path).to_owned();
        let (toggle, drop, menu) = (path.clone(), path.clone(), path.clone());
        let workspace = cx.entity();
        side_row(format!("folder:{path}"), depth, cx)
            .role(Role::Button)
            .aria_expanded(open)
            .child(
                Icon::new(if open { IconName::ChevronDown } else { IconName::ChevronRight })
                    .xsmall()
                    .text_color(cx.theme().muted_foreground),
            )
            .child(
                Icon::new(if open { IconName::FolderOpen } else { IconName::Folder })
                    .small()
                    .text_color(cx.theme().muted_foreground),
            )
            .child(div().flex_1().min_w_0().truncate().child(name))
            .drag_over::<DragHost>(|s, _, _, cx| s.bg(cx.theme().selection))
            .on_drop(cx.listener(move |w, drag: &DragHost, window, cx| {
                w.move_host(&drag.0, &drop, window, cx);
                cx.stop_propagation();
            }))
            .on_click(cx.listener(move |w, _, _, cx| {
                if !w.collapsed.remove(&toggle) {
                    w.collapsed.insert(toggle.clone());
                }
                cx.notify();
            }))
            .context_menu(move |popup, _, _| {
                let item = |label: &'static str, icon: IconName, run: fn(&mut Self, &str, &mut Window, &mut Context<Self>)| {
                    let (workspace, path) = (workspace.clone(), menu.clone());
                    PopupMenuItem::new(label).icon(Icon::new(icon)).on_click(move |_, window, cx| {
                        workspace.update(cx, |w, cx| run(w, &path, window, cx));
                    })
                };
                popup
                    .item(item("在此新增主機", IconName::Plus, |w, path, window, cx| {
                        w.edit_host(None, path, window, cx);
                    }))
                    .item(item("在此新增子資料夾", IconName::FolderPlus, |w, path, window, cx| {
                        FolderForm::open(path, &w.shared, window, cx);
                    }))
                    .separator()
                    .item(
                        item("刪除資料夾", IconName::Trash, |w, path, window, cx| {
                            let target = path.to_owned();
                            w.delete(
                                format!("刪除資料夾「{path}」？"),
                                "其中的主機會移到上一層，不會被刪除。",
                                move |s| s.store.delete_folder(&target),
                                window,
                                cx,
                            );
                        })
                        .danger(),
                    )
            })
    }

    fn render_host(
        &self,
        host: Host,
        depth: usize,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let icon = match host.kind {
            HostKind::Ssh => IconName::Server,
            HostKind::Local => IconName::SquareTerminal,
        };
        let color = host.color.map_or(cx.theme().muted_foreground, |c| rgb(c.rgb()).into());
        let tip: SharedString = match &host.kind {
            HostKind::Ssh => format!("{}:{}", host.host, host.port).into(),
            HostKind::Local => host.shell.clone().unwrap_or_else(|| "預設 shell".into()).into(),
        };
        let name = host.name.clone();
        let (open, drag, folder) = (name.clone(), name.clone(), host.folder.clone());
        let workspace = cx.entity();
        side_row(format!("host:{name}"), depth, cx)
            .role(Role::Button)
            // 與資料夾的展開箭頭對齊。
            .child(div().size_3().flex_none())
            .child(Icon::new(icon).small().text_color(color))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(name.clone()),
            )
            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
            .on_drag(DragHost(drag), |drag, _, _, cx| {
                let label = drag.0.clone().into();
                cx.new(|_| DragLabel(label))
            })
            .on_drop(cx.listener(move |w, drag: &DragHost, window, cx| {
                w.move_host(&drag.0, &folder, window, cx);
                cx.stop_propagation();
            }))
            .on_click(cx.listener(move |w, _, window, cx| w.open_host(&open, window, cx)))
            .context_menu(move |popup, _, _| {
                let item = |label: &'static str, icon: IconName, run: fn(&mut Self, &Host, &mut Window, &mut Context<Self>)| {
                    let (workspace, host) = (workspace.clone(), host.clone());
                    PopupMenuItem::new(label).icon(Icon::new(icon)).on_click(move |_, window, cx| {
                        workspace.update(cx, |w, cx| run(w, &host, window, cx));
                    })
                };
                popup
                    .item(
                        item("開啟", IconName::SquareTerminal, |w, host, window, cx| {
                            w.open_host(&host.name, window, cx);
                        }),
                    )
                    .item(
                        item("編輯", IconName::Pencil, |w, host, window, cx| {
                            w.edit_host(Some(host.clone()), "", window, cx);
                        }),
                    )
                    .separator()
                    .item(
                        item("刪除", IconName::Trash, |w, host, window, cx| {
                            let name = host.name.clone();
                            w.delete(
                                format!("刪除主機「{name}」？"),
                                "已開啟的分頁不受影響。刪除後無法復原。",
                                move |s| s.store.delete_host(&name),
                                window,
                                cx,
                            );
                        })
                        .danger(),
                    )
            })
    }

    fn open_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        SettingsForm::open(&self.shared, cx.weak_entity(), window, cx);
    }

    // ---- 分頁列與狀態 ----

    fn render_tabs(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let collapsed = self.shared.read(cx).settings.sidebar_collapsed;
        let tabs: Vec<_> =
            (0..self.tabs.len()).map(|i| self.render_tab(i, cx).into_any_element()).collect();
        h_flex()
            .h(rems(2.25))
            .flex_none()
            .bg(cx.theme().sidebar)
            .border_b_1()
            .border_color(cx.theme().sidebar_border)
            .when(collapsed, |s| {
                s.child(div().px_1().child(
                    icon_button("expand", IconName::PanelLeftOpen, "展開側欄（Ctrl+Shift+B）")
                        .on_click(cx.listener(|w, _, window, cx| w.toggle_sidebar(window, cx))),
                ))
            })
            .child(
                h_flex()
                    .id("tabs")
                    .h_full()
                    .min_w_0()
                    .overflow_x_scroll()
                    .track_scroll(&self.tab_scroll)
                    .children(tabs),
            )
            .child(div().px_1().child(
                icon_button("new-tab", IconName::Plus, tip!("新增本機分頁", "T"))
                    .on_click(cx.listener(|w, _, window, cx| w.open_local(None, None, window, cx))),
            ))
            .child(
                // 拖到分頁列空白處移到最後。
                div().id("tabs-end").flex_1().h_full().on_drop(cx.listener(
                    |w, drag: &DragTab, _, cx| w.move_tab(drag.0, usize::MAX, cx),
                )),
            )
    }

    fn render_tab(&self, index: usize, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let tab = &self.tabs[index];
        let (id, active) = (tab.id, index == self.active);
        let color: Option<LabelColor> = tab
            .host
            .as_deref()
            .and_then(|h| self.shared.read(cx).store.data.host(h))
            .and_then(|h| h.color);
        let theme = self.shared.read(cx).theme();
        let (icon, note, warn) = match &tab.status {
            Status::Connecting => (IconName::LoaderCircle, Some("連線中"), false),
            Status::Connected if tab.is_ssh => (IconName::Server, None, false),
            Status::Connected => (IconName::SquareTerminal, None, false),
            Status::Ended => (IconName::SquareTerminal, Some("已結束"), false),
            Status::Disconnected { .. } => (IconName::Unplug, Some("已斷線"), true),
        };
        let title: SharedString = tab.title.clone().into();
        let drag_title = title.clone();
        let note_color = if warn { rgb(theme.error).into() } else { cx.theme().muted_foreground };
        h_flex()
            .id(("tab", id as usize))
            .group("tab")
            .relative()
            .h_full()
            .flex_none()
            .min_w(rems(7.0))
            .max_w(rems(16.0))
            .pl_3()
            .pr_1()
            .gap_2()
            .text_sm()
            .border_r_1()
            .border_color(cx.theme().sidebar_border)
            .cursor_pointer()
            .role(Role::Tab)
            .aria_selected(active)
            .map(|s| {
                if active {
                    s.bg(rgb(theme.background)).text_color(cx.theme().foreground)
                } else {
                    s.text_color(cx.theme().muted_foreground).hover(|s| s.bg(cx.theme().muted))
                }
            })
            .child(Icon::new(icon).small().when(warn, |i| i.text_color(note_color)))
            .child(div().flex_1().min_w_0().truncate().child(title))
            .children(note.map(|n| div().flex_none().text_xs().text_color(note_color).child(n)))
            .child(
                div()
                    .when(!active, |s| s.invisible().group_hover("tab", |s| s.visible()))
                    .child(
                        icon_button(("close-tab", id as usize), IconName::X, tip!("關閉", "W"))
                            .xsmall()
                            .on_click(cx.listener(move |w, _, window, cx| {
                                cx.stop_propagation();
                                w.close_tab(id, window, cx);
                            })),
                    ),
            )
            .children(color.map(|c| {
                div().absolute().left_0().right_0().bottom_0().h(px(2.0)).bg(rgb(c.rgb()))
            }))
            .on_click(cx.listener(move |w, _, window, cx| {
                if let Some(index) = w.index_of(id) {
                    w.activate(index, window, cx);
                }
            }))
            .on_aux_click(cx.listener(move |w, e: &ClickEvent, window, cx| {
                if e.is_middle_click() {
                    w.close_tab(id, window, cx);
                }
            }))
            .on_drag(DragTab(id), move |_, _, _, cx| cx.new(|_| DragLabel(drag_title.clone())))
            .drag_over::<DragTab>(|s, _, _, cx| s.bg(cx.theme().selection))
            .on_drop(cx.listener(move |w, drag: &DragTab, _, cx| {
                if let Some(to) = w.index_of(id) {
                    w.move_tab(drag.0, to, cx);
                }
            }))
    }

    /// 斷線時顯示在畫面上方。
    fn render_banner(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let tab = self.tabs.get(self.active)?;
        let Status::Disconnected { why, retry_at } = &tab.status else { return None };
        let id = tab.id;
        let next = retry_at.map(|at| {
            let seconds = at.saturating_duration_since(Instant::now()).as_secs_f32().ceil();
            format!("{seconds:.0} 秒後第 {} 次重新連線", tab.reconnect.attempt() + 1)
        });
        let error = rgb(self.shared.read(cx).theme().error);
        Some(
            h_flex()
                .flex_none()
                .px_3()
                .py_1p5()
                .gap_3()
                .text_sm()
                .bg(cx.theme().muted)
                .border_b_1()
                .border_color(cx.theme().border)
                .child(Icon::new(IconName::Unplug).small().text_color(error))
                .child(div().flex_1().min_w_0().truncate().child(format!("已斷線：{why}")))
                .children(
                    next.map(|n| div().flex_none().text_color(cx.theme().muted_foreground).child(n)),
                )
                .child(
                    Button::new("reconnect")
                        .primary()
                        .small()
                        .icon(Icon::new(IconName::RefreshCw))
                        .label("立即重新連線")
                        .on_click(cx.listener(move |w, _, window, cx| {
                            w.reconnect(id, true, cx);
                            w.focus_terminal(window, cx);
                        })),
                ),
        )
    }

    fn with_view(
        &mut self,
        cx: &mut Context<Self>,
        f: impl FnOnce(&mut TerminalView, &mut Context<TerminalView>),
    ) {
        if let Some(view) = self.active_view() {
            view.clone().update(cx, f);
        }
    }
}

fn icon_button(id: impl Into<ElementId>, icon: IconName, tip: &'static str) -> Button {
    Button::new(id).ghost().small().icon(Icon::new(icon)).tooltip(tip).accessibility_label(tip)
}

fn side_row(id: String, depth: usize, cx: &App) -> Stateful<Div> {
    h_flex()
        .id(SharedString::from(id))
        .h(rems(1.75))
        .w_full()
        .flex_none()
        .pl(rems(0.375 + depth as f32 * 0.875))
        .pr_2()
        .gap_1p5()
        .rounded(cx.theme().radius)
        .text_sm()
        .cursor_pointer()
        .border_1()
        .border_color(transparent_black())
        .tab_index(0)
        .focus_visible(|s| s.border_color(cx.theme().ring))
        .hover(|s| s.bg(cx.theme().muted))
}

impl Render for Workspace {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let shared = self.shared.read(cx);
        let collapsed = shared.settings.sidebar_collapsed;
        let background = rgb(shared.theme().background);
        h_flex()
            .key_context("Workspace")
            .track_focus(&self.focus)
            .size_full()
            .items_stretch()
            .bg(background)
            .text_color(cx.theme().foreground)
            .on_action(cx.listener(|w, _: &NewTab, window, cx| w.open_local(None, None, window, cx)))
            .on_action(cx.listener(|w, _: &CloseTab, window, cx| {
                if let Some(tab) = w.tabs.get(w.active) {
                    w.close_tab(tab.id, window, cx);
                }
            }))
            .on_action(cx.listener(|w, _: &Find, window, cx| {
                let Some(view) = w.active_view().cloned() else { return };
                if view.read(cx).is_fullscreen_program() {
                    // 交給 vim、less 等程式。
                    cx.propagate();
                } else {
                    view.update(cx, |view, cx| view.open_find(window, cx));
                }
            }))
            .on_action(cx.listener(|w, _: &Copy, _, cx| {
                w.with_view(cx, |view, cx| {
                    view.copy(cx);
                });
            }))
            .on_action(cx.listener(|w, _: &Paste, _, cx| w.with_view(cx, |view, cx| view.paste(cx))))
            .on_action(cx.listener(|w, _: &PageUp, _, cx| {
                w.with_view(cx, |view, cx| view.scroll_page(true, cx));
            }))
            .on_action(cx.listener(|w, _: &PageDown, _, cx| {
                w.with_view(cx, |view, cx| view.scroll_page(false, cx));
            }))
            .on_action(cx.listener(|w, _: &ZoomIn, window, cx| {
                w.change_settings(|s| s.font_size += 1.0, window, cx);
            }))
            .on_action(cx.listener(|w, _: &ZoomOut, window, cx| {
                w.change_settings(|s| s.font_size -= 1.0, window, cx);
            }))
            .on_action(cx.listener(|w, _: &ZoomReset, window, cx| {
                let size = Settings::default().font_size;
                w.change_settings(|s| s.font_size = size, window, cx);
            }))
            .on_action(cx.listener(|w, _: &ToggleSidebar, window, cx| w.toggle_sidebar(window, cx)))
            .on_action(cx.listener(|w, _: &OpenSettings, window, cx| w.open_settings(window, cx)))
            .when(!collapsed, |s| s.child(self.render_sidebar(cx)))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .child(self.render_tabs(cx))
                    .children(self.render_banner(cx))
                    .child(div().flex_1().min_h_0().map(|s| match self.active_view() {
                        Some(view) => s.child(view.clone()),
                        None => s.child(
                            v_flex()
                                .size_full()
                                .items_center()
                                .justify_center()
                                .gap_3()
                                .text_sm()
                                .text_color(cx.theme().muted_foreground)
                                .child("從側欄選一台主機，或開啟本機終端機。")
                                .child(
                                    Button::new("empty-new")
                                        .icon(Icon::new(IconName::SquareTerminal))
                                        .label("新增本機分頁")
                                        .on_click(cx.listener(|w, _, window, cx| {
                                            w.open_local(None, None, window, cx);
                                        })),
                                ),
                        ),
                    })),
            )
    }
}
