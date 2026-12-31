//! 終端引擎：每個分頁一個，負責把後端輸出變成字元格。

use std::{
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicU64, Ordering},
        mpsc::RecvTimeoutError,
    },
    thread,
    time::{Duration, Instant},
};

use alacritty_terminal::{
    Term,
    event::{Event, EventListener},
    grid::{Dimensions, Scroll},
    index::{Column, Line, Point},
    term::{Config, Osc52, TermMode, cell::Flags},
    vte::ansi::{Processor, Rgb},
};

use crate::{
    backend::*,
    cat,
    osc::{Piece, Scanner},
    settings::{Settings, ThemeName},
    shell::{
        integration::ShellKind,
        prompt::{asks_password, looks_like_prompt},
        tracker::{Tracker, line_text},
    },
    theme::TermTheme,
};

/// 遠端安靜這麼久才送出設定指令，避免打斷登入訊息。
const QUIET: Duration = Duration::from_millis(150);
/// 等不到提示字元或回應時放棄 shell integration。
const INTEGRATION_WAIT: Duration = Duration::from_secs(10);
const INTEGRATION_REPLY: Duration = Duration::from_secs(3);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EngineEvent {
    Backend(BackendEvent),
    Exited(Exit),
}

/// 終端核心要求回覆給遠端的內容，解析完一批資料後一次送出。
#[derive(Clone, Default)]
pub struct Listener(Arc<Mutex<Vec<Event>>>);

impl EventListener for Listener {
    fn send_event(&self, event: Event) {
        // 分頁標題與剪貼簿（OSC 52）依規格忽略。
        if matches!(event, Event::PtyWrite(_) | Event::ColorRequest(..)) {
            self.0.lock().unwrap().push(event);
        }
    }
}

struct Dims(Size);

impl Dimensions for Dims {
    fn total_lines(&self) -> usize {
        self.screen_lines()
    }
    fn screen_lines(&self) -> usize {
        self.0.rows as usize
    }
    fn columns(&self) -> usize {
        self.0.cols as usize
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Options {
    pub theme: ThemeName,
    pub scrollback: usize,
    pub shell_integration: bool,
    pub command_colors: bool,
}

impl From<&Settings> for Options {
    fn from(s: &Settings) -> Self {
        Self {
            theme: s.theme,
            scrollback: s.scrollback,
            shell_integration: s.shell_integration,
            command_colors: s.command_colors,
        }
    }
}

/// 送出 shell integration 設定指令的進度。
enum Setup {
    Done,
    /// 等待提示字元出現。
    Waiting { since: Instant },
    /// 已送出，隱藏輸出直到收到 `ready`。
    Hidden { since: Instant, output: Vec<u8>, typed: Vec<u8> },
}

enum CatPhase {
    /// 指令已送出，隱藏它的回顯。
    Starting,
    Receiving(Vec<u8>),
    /// 中止後，捨棄剩餘輸出直到提示字元出現。
    Cancelled(Instant),
}

struct CatJob {
    id: u32,
    path: String,
    phase: CatPhase,
    deadline: Instant,
}

/// 搜尋結果；行號為累計行號，輸出新內容後仍指向同一行。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Match {
    pub start: (u64, usize),
    /// 含最後一格。
    pub end: (u64, usize),
}

pub struct State {
    pub term: Term<Listener>,
    parser: Processor,
    listener: Listener,
    scanner: Scanner,
    tracker: Tracker,
    options: Options,
    size: Size,
    is_ssh: bool,
    setup: Setup,
    shell: ShellKind,
    cat: Option<CatJob>,
    next_cat: u32,
    /// 每次連接後端就加一，讓舊的讀取執行緒停止作用。
    generation: u64,
    /// 要送往後端的資料，解除鎖定後寫出。
    outbox: Vec<u8>,
}

pub struct Terminal {
    state: Mutex<State>,
    backend: Mutex<Option<Box<dyn TerminalBackend>>>,
    wake: async_channel::Sender<()>,
    events: async_channel::Sender<EngineEvent>,
}

/// 畫面端持有的接收器。
pub struct Signals {
    /// 有新輸出。最多保留一個待處理的通知，大量輸出時自動合併。
    pub wake: async_channel::Receiver<()>,
    pub events: async_channel::Receiver<EngineEvent>,
}

pub static PARSED_BYTES: AtomicU64 = AtomicU64::new(0);

fn term_config(options: &Options) -> Config {
    Config {
        scrolling_history: options.scrollback,
        osc52: Osc52::Disabled,
        ..Config::default()
    }
}

impl Terminal {
    pub fn new(options: Options, size: Size) -> (Arc<Self>, Signals) {
        let (wake, wake_rx) = async_channel::bounded(1);
        let (events, events_rx) = async_channel::unbounded();
        let listener = Listener::default();
        let state = State {
            term: Term::new(term_config(&options), &Dims(size), listener.clone()),
            parser: Processor::new(),
            listener,
            scanner: Scanner::default(),
            tracker: Tracker::default(),
            options,
            size,
            is_ssh: false,
            setup: Setup::Done,
            shell: ShellKind::Other,
            cat: None,
            next_cat: 1,
            generation: 0,
            outbox: Vec::new(),
        };
        let terminal =
            Self { state: Mutex::new(state), backend: Mutex::new(None), wake, events };
        (Arc::new(terminal), Signals { wake: wake_rx, events: events_rx })
    }

    pub fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn size(&self) -> Size {
        self.lock().size
    }

    fn notify(&self) {
        let _ = self.wake.try_send(());
    }

    /// 直接在終端機顯示文字，不經過後端。
    pub fn print(&self, text: &str) {
        self.lock().feed(text.as_bytes());
        self.notify();
    }

    /// 接上新的後端。既有的畫面與歷史會保留。
    pub fn attach(self: &Arc<Self>, mut backend: Box<dyn TerminalBackend>, is_ssh: bool) {
        let Some(output) = backend.take_output() else { return };
        let generation = {
            let mut st = self.lock();
            st.generation += 1;
            st.is_ssh = is_ssh;
            st.shell = ShellKind::Other;
            st.setup = Setup::Done;
            st.cat = None;
            st.scanner = Scanner::default();
            st.tracker.reset();
            backend.resize(st.size);
            st.generation
        };
        *self.backend.lock().unwrap() = Some(backend);

        let terminal = Arc::downgrade(self);
        let spawned = thread::Builder::new().name("terminal-read".into()).spawn(move || {
            loop {
                let Some(t) = terminal.upgrade() else { return };
                let wait = t.lock().next_deadline().unwrap_or(Duration::from_millis(500));
                drop(t);
                let received = output.data.recv_timeout(wait);
                let Some(t) = terminal.upgrade() else { return };
                let mut st = t.lock();
                if st.generation != generation {
                    return;
                }
                if let Some(shell) = output.shell.get() {
                    st.shell_detected(*shell);
                }
                let ended = match received {
                    Ok(data) => {
                        PARSED_BYTES.fetch_add(data.len() as u64, Ordering::Relaxed);
                        st.process(&data);
                        false
                    },
                    Err(RecvTimeoutError::Timeout) => {
                        st.idle();
                        false
                    },
                    Err(RecvTimeoutError::Disconnected) => {
                        st.finish_output();
                        true
                    },
                };
                let changed = received_any(&st, ended);
                let out = std::mem::take(&mut st.outbox);
                drop(st);
                t.write(&out);
                for event in output.events.try_iter() {
                    let _ = t.events.try_send(EngineEvent::Backend(event));
                }
                if changed {
                    t.notify();
                }
                if ended {
                    let exit = output.exit.lock().unwrap().take();
                    let exit = exit.unwrap_or_else(|| Exit::Lost("連線中斷".into()));
                    let _ = t.events.try_send(EngineEvent::Exited(exit));
                    return;
                }
            }
        });
        if let Err(e) = spawned {
            self.print(&format!("\x1b[31m無法建立執行緒：{e}\x1b[0m\r\n"));
        }
    }

    /// 結束目前的後端，並忽略它之後的輸出。
    pub fn detach(&self) {
        self.lock().generation += 1;
        self.backend.lock().unwrap().take();
    }

    fn write(&self, data: &[u8]) {
        if !data.is_empty()
            && let Some(backend) = &*self.backend.lock().unwrap()
        {
            backend.write(data);
        }
    }

    /// 使用者輸入。
    pub fn input(&self, data: &[u8]) {
        let out = {
            let mut st = self.lock();
            st.term.scroll_display(Scroll::Bottom);
            st.term.selection = None;
            st.user_input(data)
        };
        self.write(&out);
        self.notify();
    }

    /// 滑鼠回報等不影響捲動位置的輸入。
    pub fn report(&self, data: &[u8]) {
        self.write(data);
    }

    pub fn resize(&self, size: Size) {
        {
            let mut st = self.lock();
            if st.size == size || size.cols < 2 || size.rows < 1 {
                return;
            }
            if st.size.cols != size.cols {
                st.tracker.invalidate();
            }
            st.size = size;
            st.term.resize(Dims(size));
        }
        if let Some(backend) = &*self.backend.lock().unwrap() {
            backend.resize(size);
        }
    }

    pub fn set_options(&self, options: Options) {
        let mut st = self.lock();
        if st.options.scrollback != options.scrollback {
            st.term.set_options(term_config(&options));
        }
        st.options = options;
        drop(st);
        self.notify();
    }
}

fn received_any(st: &State, ended: bool) -> bool {
    // 隱藏中的輸出不需要重畫。
    ended || !matches!(st.setup, Setup::Hidden { .. })
}

impl State {
    fn feed(&mut self, data: &[u8]) {
        self.parser.advance(&mut self.term, data);
        for event in std::mem::take(&mut *self.listener.0.lock().unwrap()) {
            match event {
                Event::PtyWrite(text) => self.outbox.extend(text.bytes()),
                Event::ColorRequest(index, format) => {
                    let c = TermTheme::get(self.options.theme).indexed(index);
                    let [_, r, g, b] = c.to_be_bytes();
                    self.outbox.extend(format(Rgb { r, g, b }).bytes());
                },
                _ => {},
            }
        }
    }

    fn next_deadline(&self) -> Option<Duration> {
        let now = Instant::now();
        let sync = self.parser.sync_timeout().sync_timeout();
        let setup = match &self.setup {
            Setup::Done => None,
            Setup::Waiting { .. } => Some(now + QUIET),
            Setup::Hidden { since, .. } => Some(*since + INTEGRATION_REPLY),
        };
        let cat = self.cat.as_ref().map(|job| match job.phase {
            CatPhase::Cancelled(since) => since + Duration::from_secs(1),
            _ => job.deadline,
        });
        [sync, setup, cat]
            .into_iter()
            .flatten()
            .min()
            .map(|at| at.saturating_duration_since(now).max(Duration::from_millis(1)))
    }

    fn shell_detected(&mut self, shell: ShellKind) {
        if self.shell != shell {
            self.shell = shell;
            if self.options.shell_integration && shell.script().is_some() {
                self.setup = Setup::Waiting { since: Instant::now() };
            }
        }
    }

    fn process(&mut self, data: &[u8]) {
        for piece in self.scanner.feed(data) {
            match piece {
                Piece::Text(text) => self.text(&text),
                Piece::Shell(mark) => {
                    if self.is_ssh {
                        if matches!(&self.cat, Some(job) if !matches!(job.phase, CatPhase::Starting)) {
                            // 提示字元出現，著色工作一定已經結束。
                            self.cat = None;
                        }
                        self.tracker.mark(&mut self.term, &mark);
                    }
                },
                Piece::Private(mark) => {
                    if self.is_ssh {
                        self.private_mark(&mark);
                    }
                },
            }
        }
        if self.is_ssh && self.options.command_colors {
            self.tracker.colorize(&mut self.term);
        }
        self.check_deadlines();
    }

    fn text(&mut self, text: &[u8]) {
        if let Setup::Hidden { output, .. } = &mut self.setup {
            output.extend_from_slice(text);
            return;
        }
        match &mut self.cat {
            Some(CatJob { phase: CatPhase::Receiving(body), .. }) => {
                // base64 與換行約為原檔的 1.4 倍，超過就不是預期的內容。
                if body.len() + text.len() <= cat::MAX_BYTES * 3 / 2 {
                    body.extend_from_slice(text);
                } else {
                    self.cancel_cat("內容超過預期大小");
                }
            },
            Some(_) => {},
            None => self.feed(text),
        }
    }

    fn private_mark(&mut self, mark: &str) {
        if mark == "ready" {
            if let Setup::Hidden { typed, .. } = std::mem::replace(&mut self.setup, Setup::Done) {
                // 清掉舊的提示字元，shell 會在原處重新顯示。
                self.feed(b"\r\x1b[J");
                self.outbox.extend(typed);
            }
            return;
        }
        let mut parts = mark.split(';');
        let (Some(kind), Some(id)) = (parts.next(), parts.next()) else { return };
        let Some(job) = &mut self.cat else { return };
        if id.parse() != Ok(job.id) || matches!(job.phase, CatPhase::Cancelled(_)) {
            return;
        }
        match kind {
            "B" => {
                job.phase = CatPhase::Receiving(Vec::new());
                self.leave_command_line();
            },
            "N" => {
                self.cat = None;
                self.leave_command_line();
            },
            "E" => {
                let Some(CatJob { path, phase: CatPhase::Receiving(body), .. }) = self.cat.take()
                else {
                    return;
                };
                match cat::decode(&body) {
                    Some(content) => {
                        let shown = cat::render(&path, &content, self.options.theme);
                        self.feed(&shown);
                    },
                    None => self.feed("\x1b[31m[檔案內容傳輸不完整]\x1b[0m\r\n".as_bytes()),
                }
            },
            _ => {},
        }
    }

    /// 移到指令列的下一行。指令的回顯被隱藏，所以要自己換行。
    fn leave_command_line(&mut self) {
        let below = self.tracker.lines_below_cursor(&self.term);
        if below > 0 {
            self.feed(format!("\x1b[{below}B").as_bytes());
        }
        self.feed(b"\r\n");
    }

    fn cancel_cat(&mut self, why: &str) {
        let Some(job) = &mut self.cat else { return };
        let starting = matches!(job.phase, CatPhase::Starting);
        job.phase = CatPhase::Cancelled(Instant::now());
        self.outbox.push(0x03);
        if starting {
            self.leave_command_line();
        }
        self.feed(format!("\x1b[33m[已中止 cat 著色：{why}]\x1b[0m\r\n").as_bytes());
    }

    /// 一段時間沒有輸出。
    fn idle(&mut self) {
        if let Setup::Waiting { since } = self.setup {
            let cursor = self.term.grid().cursor.point;
            let before = line_text(&self.term, cursor.line, cursor.column.0);
            let alt = self.term.mode().contains(TermMode::ALT_SCREEN);
            if !alt
                && looks_like_prompt(&before)
                && let Some(script) = self.shell.script()
            {
                self.outbox.extend(script.bytes());
                self.outbox.push(b'\r');
                self.setup =
                    Setup::Hidden { since: Instant::now(), output: Vec::new(), typed: Vec::new() };
            } else if since.elapsed() > INTEGRATION_WAIT {
                self.setup = Setup::Done;
            }
        }
        self.check_deadlines();
    }

    fn check_deadlines(&mut self) {
        let now = Instant::now();
        if self.parser.sync_timeout().sync_timeout().is_some_and(|at| at <= now) {
            self.parser.stop_sync(&mut self.term);
        }
        if matches!(&self.setup, Setup::Hidden { since, .. } if since.elapsed() > INTEGRATION_REPLY) {
            self.reveal();
        }
        if let Some(job) = &self.cat {
            match job.phase {
                CatPhase::Cancelled(since) if since.elapsed() >= Duration::from_secs(1) => {
                    self.cat = None;
                },
                CatPhase::Cancelled(_) => {},
                _ if job.deadline <= now => self.cancel_cat("超過 15 秒沒有完成"),
                _ => {},
            }
        }
    }

    /// 設定指令沒有回應：把隱藏的輸出照實顯示。
    fn reveal(&mut self) {
        if let Setup::Hidden { output, typed, .. } =
            std::mem::replace(&mut self.setup, Setup::Done)
        {
            self.feed(&output);
            self.outbox.extend(typed);
        }
    }

    fn finish_output(&mut self) {
        self.reveal();
        self.cat = None;
        self.parser.stop_sync(&mut self.term);
        // 斷線時可能停在全螢幕程式中，還原成一般畫面。
        if self.term.mode().contains(TermMode::ALT_SCREEN) {
            self.feed(b"\x1b[?1049l");
        }
        self.feed(b"\x1b[0m\x1b[?25h\x1b[?1l\x1b[?1000l\x1b[?1002l\x1b[?1003l\x1b[?2004l\x1b7\x1b[r\x1b8");
        if self.term.grid().cursor.point.column.0 != 0 {
            self.feed(b"\r\n");
        }
        self.outbox.clear();
    }

    /// 回傳實際要送往後端的資料。
    fn user_input(&mut self, data: &[u8]) -> Vec<u8> {
        if !self.is_ssh {
            return data.to_vec();
        }
        match &mut self.setup {
            // 使用者已經開始打字，就不再插入設定指令。
            Setup::Waiting { .. } => self.setup = Setup::Done,
            Setup::Hidden { typed, .. } => {
                typed.extend_from_slice(data);
                return Vec::new();
            },
            Setup::Done => {},
        }
        if self.cat.is_some() && data.contains(&0x03) {
            self.cancel_cat("使用者中斷");
            return std::mem::take(&mut self.outbox);
        }

        let command = self.tracker.before_input(&self.term, data);
        if self.cat.is_none()
            && let Some(path) = command.as_deref().and_then(cat::parse)
            && let Some(remote) = cat::remote_command(&path, self.next_cat, self.shell)
        {
            self.cat = Some(CatJob {
                id: self.next_cat,
                path,
                phase: CatPhase::Starting,
                deadline: Instant::now() + cat::TIMEOUT,
            });
            self.next_cat += 1;
            // Ctrl+E、Ctrl+U：清空目前的輸入，換成包裝後的指令。
            return format!("\x05\x15{remote}\r").into_bytes();
        }
        data.to_vec()
    }

    pub fn is_integrated(&self) -> bool {
        self.tracker.is_integrated()
    }

    /// 游標所在位置是否正在詢問密碼。
    pub fn asks_password(&self) -> bool {
        if self.term.mode().contains(TermMode::ALT_SCREEN) {
            return false;
        }
        let cursor = self.term.grid().cursor.point;
        asks_password(&line_text(&self.term, cursor.line, cursor.column.0))
    }

    pub fn absolute(&self, line: Line) -> u64 {
        (self.term.grid().scrolled() as i64 + i64::from(line.0)).max(0) as u64
    }

    pub fn relative(&self, line: u64) -> Line {
        Line((line as i64 - self.term.grid().scrolled() as i64) as i32)
    }

    /// 由 `line` 所在的邏輯行（含折行）取出文字，以及每個字元的位置。
    pub fn logical_line(&self, line: Line) -> (Vec<char>, Vec<Point>) {
        let last = self.term.last_column();
        let wraps = |l: Line| self.term.grid()[l][last].flags.contains(Flags::WRAPLINE);
        let mut first = line;
        while first > self.term.topmost_line() && wraps(first - 1) {
            first -= 1;
        }
        let (mut text, mut points) = (Vec::new(), Vec::new());
        let mut line = first;
        loop {
            for column in 0..self.term.columns() {
                let cell = &self.term.grid()[line][Column(column)];
                let spacer = Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER;
                if !cell.flags.intersects(spacer) {
                    text.push(cell.c);
                    points.push(Point::new(line, Column(column)));
                }
            }
            if line >= self.term.bottommost_line() || !wraps(line) {
                return (text, points);
            }
            line += 1;
        }
    }

    /// 指定位置的網址與它涵蓋的範圍。
    pub fn link_at(&self, point: Point) -> Option<(String, Point, Point)> {
        let (text, points) = self.logical_line(point.line);
        let range = crate::links::find(&text)
            .into_iter()
            .find(|r| points[r.start] <= point && point <= points[r.end - 1])?;
        Some((text[range.clone()].iter().collect(), points[range.start], points[range.end - 1]))
    }

    /// 在目前畫面與歷史中搜尋文字，由舊到新。
    pub fn search(&self, query: &str, case_sensitive: bool) -> Vec<Match> {
        const LIMIT: usize = 10_000;
        let fold = |c: char| if case_sensitive { c } else { c.to_lowercase().next().unwrap_or(c) };
        let query: Vec<char> = query.chars().map(fold).collect();
        let mut found = Vec::new();
        if query.is_empty() {
            return found;
        }
        let mut line = self.term.topmost_line();
        while line <= self.term.bottommost_line() {
            let (text, points) = self.logical_line(line);
            let text: Vec<char> = text.into_iter().map(fold).collect();
            let mut i = 0;
            while i + query.len() <= text.len() {
                if text[i..i + query.len()] == query[..] {
                    let at = |p: Point| (self.absolute(p.line), p.column.0);
                    found.push(Match { start: at(points[i]), end: at(points[i + query.len() - 1]) });
                    if found.len() == LIMIT {
                        return found;
                    }
                    i += query.len();
                } else {
                    i += 1;
                }
            }
            line = points.last().map_or(line, |p| p.line) + 1;
        }
        found
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::shell::{lexer::Class, tracker::color_class};
    use std::sync::mpsc::Receiver;

    pub fn options() -> Options {
        Options::from(&Settings::default())
    }

    struct Fake {
        output: Option<Output>,
        written: std::sync::mpsc::Sender<Vec<u8>>,
    }
    impl TerminalBackend for Fake {
        fn take_output(&mut self) -> Option<Output> {
            self.output.take()
        }
        fn write(&self, data: &[u8]) {
            let _ = self.written.send(data.to_vec());
        }
        fn resize(&self, _: Size) {}
    }

    /// 不經執行緒、直接操作狀態的 SSH 終端機。
    fn ssh(cols: u16) -> Arc<Terminal> {
        let (t, _) = Terminal::new(options(), Size { cols, rows: 10 });
        {
            let mut st = t.lock();
            st.is_ssh = true;
            st.shell = ShellKind::Bash;
        }
        t
    }

    fn fg(st: &State, line: i32, col: usize) -> Option<Class> {
        color_class(st.term.grid()[Line(line)][Column(col)].fg)
    }

    fn row(st: &State, line: i32) -> String {
        line_text(&st.term, Line(line), 200).trim_end().to_owned()
    }

    const PROMPT: &[u8] = b"\x1b]133;D;0\x07\x1b]133;A\x07me$ \x1b]133;B\x07";

    #[test]
    fn typed_commands_are_coloured_and_keep_their_colour() {
        let t = ssh(40);
        let mut st = t.lock();
        st.process(PROMPT);
        st.process(b"git log -1");
        assert_eq!(fg(&st, 0, 0), None);
        assert_eq!(fg(&st, 0, 4), Some(Class::Command));
        assert_eq!(fg(&st, 0, 8), Some(Class::Subcommand));
        assert_eq!(fg(&st, 0, 12), Some(Class::Flag));
        st.user_input(b"\r");
        st.process(b"\r\ngit output\r\n");
        assert_eq!(fg(&st, 0, 4), Some(Class::Command));
        assert_eq!(fg(&st, 1, 0), None);
    }

    #[test]
    fn colour_works_without_integration_and_across_wraps() {
        let t = ssh(12);
        let mut st = t.lock();
        st.process(b"root@h:~# ");
        st.user_input(b"l");
        st.process(b"ls /etc/passwd");
        assert_eq!(fg(&st, 0, 10), Some(Class::Command));
        assert_eq!(fg(&st, 1, 1), Some(Class::Path));
        assert!(!st.is_integrated());
    }

    #[test]
    fn remote_colours_are_left_alone() {
        let t = ssh(40);
        let mut st = t.lock();
        st.process(PROMPT);
        st.process(b"\x1b[32mgit\x1b[0m log");
        assert_eq!(fg(&st, 0, 8), None);
    }

    #[test]
    fn failed_commands_are_marked_on_their_line() {
        let t = ssh(40);
        let mut st = t.lock();
        let failed = |st: &State, line| {
            st.term.grid()[Line(line)][Column(0)].flags.contains(Flags::COMMAND_FAILED)
        };
        st.process(PROMPT);
        st.process(b"false");
        st.user_input(b"\r");
        // 輸出把指令行捲進歷史，標記仍要落在正確的行。
        st.process(b"\r\n");
        for _ in 0..15 {
            st.process(b"x\r\n");
        }
        st.process(b"\x1b]133;D;1\x07\x1b]133;A\x07me$ \x1b]133;B\x07");
        let line = -(st.term.grid().scrolled() as i32);
        assert_eq!(row(&st, line), "me$ false");
        assert!(failed(&st, line));
        // 空白指令重複回報上一次的離開碼，不應標記。
        st.user_input(b"\r");
        st.process(b"\r\n\x1b]133;D;1\x07\x1b]133;A\x07me$ \x1b]133;B\x07");
        let cursor = st.term.grid().cursor.point.line.0;
        assert!(!failed(&st, cursor - 1) && !failed(&st, cursor));
    }

    #[test]
    fn integration_is_hidden_from_the_screen() {
        let t = ssh(40);
        let mut st = t.lock();
        st.shell = ShellKind::Other;
        st.process(b"Welcome\r\nme$ ");
        st.shell_detected(ShellKind::Bash);
        st.idle();
        assert!(String::from_utf8_lossy(&st.outbox).contains("__tm_p"));
        st.outbox.clear();
        assert!(st.user_input(b"l").is_empty());
        st.process(b" __tm_p(){ ... }\r\n");
        assert_eq!(row(&st, 1), "me$");
        st.process(b"\x1b]7000;ready\x07");
        st.process(PROMPT);
        assert_eq!((row(&st, 1), row(&st, 2)), ("me$".into(), String::new()));
        assert_eq!(st.outbox, b"l");
    }

    #[test]
    fn integration_waits_for_a_prompt_and_gives_up_politely() {
        let t = ssh(40);
        let mut st = t.lock();
        st.shell = ShellKind::Other;
        st.process(b"Enter a new password: ");
        st.shell_detected(ShellKind::Bash);
        st.idle();
        assert!(st.outbox.is_empty());
        st.process(b"\r\nme$ ");
        st.idle();
        st.process(b"echoed");
        if let Setup::Hidden { since, .. } = &mut st.setup {
            *since -= Duration::from_secs(5);
        }
        st.idle();
        assert_eq!(row(&st, 1), "me$ echoed");
    }

    #[test]
    fn cat_is_replaced_and_rendered() {
        let t = ssh(60);
        let mut st = t.lock();
        st.process(PROMPT);
        st.process(b"cat a.json");
        let sent = String::from_utf8(st.user_input(b"\r")).unwrap();
        assert!(sent.starts_with("\x05\x15") && sent.contains("7000;B;1") && sent.ends_with('\r'));
        st.process(sent.replace(['\x05', '\x15'], "").as_bytes());
        assert_eq!(row(&st, 0), "me$ cat a.json");
        // {"a": 1}
        st.process(b"\r\n\x1b]7000;B;1\x07eyJhIj\r\nogMX0K\r\n\x1b]7000;E;1\x07");
        st.process(PROMPT);
        assert_eq!(row(&st, 1), r#"{"a": 1}"#);
        assert_eq!(row(&st, 2), "me$");
    }

    #[test]
    fn cat_falls_back_and_times_out() {
        let t = ssh(60);
        let mut st = t.lock();
        st.process(PROMPT);
        st.process(b"cat none");
        st.user_input(b"\r");
        st.process(b"\x1b]7000;N;1\x07cat: none: No such file\r\n");
        assert_eq!(row(&st, 1), "cat: none: No such file");

        st.process(PROMPT);
        st.process(b"cat slow");
        st.user_input(b"\r");
        st.cat.as_mut().unwrap().deadline = Instant::now();
        st.idle();
        assert_eq!(st.outbox, [0x03]);
        assert!(row(&st, 3).contains("15 秒"));
        st.process(b"leftover");
        st.process(PROMPT);
        assert_eq!(row(&st, 4), "me$");
    }

    #[test]
    fn search_covers_history_wraps_and_case() {
        let t = ssh(10);
        let mut st = t.lock();
        st.process("Needle\r\n".as_bytes());
        for _ in 0..30 {
            st.process(b"-\r\n");
        }
        st.process("12345678中文needle".as_bytes());
        let all = st.search("needle", false);
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].start, (0, 0));
        assert_eq!(all[1].start.1, 2);
        assert_eq!(st.search("needle", true).len(), 1);
        assert_eq!(st.search("中文", true).len(), 1);
        assert!(st.search("", false).is_empty());
    }

    #[test]
    fn links_are_found_across_wrapped_lines() {
        let t = ssh(20);
        let mut st = t.lock();
        st.process(b"go https://example.com/a/long/path ok");
        let (url, ..) = st.link_at(Point::new(Line(1), Column(5))).unwrap();
        assert_eq!(url, "https://example.com/a/long/path");
        assert!(st.link_at(Point::new(Line(0), Column(0))).is_none());
    }

    #[test]
    fn password_prompts_are_ignored_in_full_screen_programs() {
        let t = ssh(40);
        let mut st = t.lock();
        st.process("[sudo] password for me: ".as_bytes());
        assert!(st.asks_password());
        st.process(b"\x1b[?1049hPassword: ");
        assert!(!st.asks_password());
    }

    #[test]
    fn history_does_not_keep_trailing_blanks() {
        let (t, _) = Terminal::new(options(), Size { cols: 200, rows: 10 });
        let mut st = t.lock();
        for i in 0..5000 {
            st.process(format!("line {i}\r\n").as_bytes());
        }
        let grid = st.term.grid();
        assert_eq!(grid.history_size(), 3000);
        assert!((1..=3000).all(|l| grid[Line(-l)].len() < 12));
    }

    fn fake(t: &Arc<Terminal>) -> (Producer, Receiver<Vec<u8>>) {
        let (producer, output) = output_pair();
        let (written, rx) = std::sync::mpsc::channel();
        t.attach(Box::new(Fake { output: Some(output), written }), true);
        (producer, rx)
    }

    #[test]
    fn reattaching_keeps_the_screen_and_ignores_the_old_backend() {
        let (t, signals) = Terminal::new(options(), Size { cols: 40, rows: 10 });
        let (old, _w) = fake(&t);
        old.data.send(b"before\r\n".to_vec()).unwrap();
        while row(&t.lock(), 0) != "before" {
            thread::sleep(Duration::from_millis(5));
        }
        let (new, _w2) = fake(&t);
        old.finish(Exit::Clean);
        let _ = old.data.send(b"stale".to_vec());
        drop(old);
        new.data.send(b"after".to_vec()).unwrap();
        new.finish(Exit::Lost("x".into()));
        drop(new);
        let event = signals.events.recv_blocking().unwrap();
        assert_eq!(event, EngineEvent::Exited(Exit::Lost("x".into())));
        let st = t.lock();
        assert_eq!((row(&st, 0), row(&st, 1)), ("before".into(), "after".into()));
    }

    #[test]
    fn terminal_queries_are_answered() {
        let (t, _signals) = Terminal::new(options(), Size { cols: 40, rows: 10 });
        let (p, written) = fake(&t);
        p.data.send(b"\x1b[6n".to_vec()).unwrap();
        assert_eq!(written.recv_timeout(Duration::from_secs(2)).unwrap(), b"\x1b[1;1R");
    }
}
