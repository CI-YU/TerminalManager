//! 終端畫面：逐格繪製、選取、搜尋、輸入法與密碼帶入。

use std::{ops::Range, sync::Arc, time::{Duration, Instant}};

use alacritty_terminal::{
    grid::{Dimensions, Scroll},
    index::{Column, Line, Point as Cell, Side},
    selection::{Selection, SelectionType},
    term::{TermMode, cell::Flags},
    vte::ansi::CursorShape,
};
use gpui_kit::{
    assets::IconName,
    base::input::{Escape, InputEvent, InputState},
    component::{
        ActiveTheme, Icon, Sizable,
        button::{Button, ButtonVariants},
        h_flex,
        input::Input,
        v_flex,
    },
    prelude::FluentBuilder,
    *,
};

use crate::{
    backend,
    engine::{Match, State, Terminal},
    icons, ime,
    input::{Mods, MouseKind, encode_key, encode_mouse, encode_paste},
    settings::UrlAction,
    shared::{Shared, rgb_hsla},
    stats,
    theme::TermTheme,
};

const PAD_LEFT: Pixels = px(12.0);
const PAD_TOP: Pixels = px(6.0);
/// 搜尋列開啟時，輸出期間重新搜尋的最短間隔。
const SEARCH_INTERVAL: Duration = Duration::from_millis(250);

pub enum ViewEvent {
    /// 點擊網址；由視窗依設定詢問或開啟。
    OpenUrl(String),
}

struct Find {
    input: Entity<InputState>,
    case_sensitive: bool,
    matches: Vec<Match>,
    current: usize,
    searched_at: Instant,
    pending: bool,
    _subscription: Subscription,
}

/// 密碼帶入清單。
struct Fill {
    items: Vec<(String, String)>,
    selected: Option<usize>,
}

#[derive(Clone, Copy)]
struct Metrics {
    bounds: Bounds<Pixels>,
    cell: Size<Pixels>,
}

impl Metrics {
    fn origin(&self) -> Point<Pixels> {
        self.bounds.origin + point(PAD_LEFT, PAD_TOP)
    }

    fn at(&self, row: usize, column: usize) -> Point<Pixels> {
        self.origin() + point(self.cell.width * column as f32, self.cell.height * row as f32)
    }
}

/// 一個畫面要畫的內容。
struct Frame {
    quads: Vec<PaintQuad>,
    paths: Vec<(Path, Hsla)>,
    text: Vec<(Point<Pixels>, ShapedLine)>,
    overlay: Vec<PaintQuad>,
    line_height: Pixels,
    hitbox: Hitbox,
    pointer: bool,
}

struct Link {
    url: String,
    start: Cell,
    end: Cell,
}

pub struct TerminalView {
    pub terminal: Arc<Terminal>,
    shared: Entity<Shared>,
    /// 目前連線的主機名稱，用來決定密碼帶入的順序。
    pub host: Option<String>,
    pub focus: FocusHandle,
    metrics: Option<Metrics>,
    marked: Option<String>,
    find: Option<Find>,
    fill: Option<Fill>,
    /// 使用者已關閉或開始打字的提示所在行。
    fill_dismissed: Option<u64>,
    asks_password: bool,
    selecting: bool,
    /// 按下左鍵時的位置；沒有拖曳就放開視為點擊。
    pressed: Option<Cell>,
    /// 已回報給遠端程式的按鍵。
    reported: Option<u8>,
    last_report: Option<(usize, usize)>,
    link: Option<Link>,
    scroll_rest: f32,
    _wake: Task<()>,
}

impl EventEmitter<ViewEvent> for TerminalView {}

impl Focusable for TerminalView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

fn mods(m: &Modifiers) -> Mods {
    Mods { ctrl: m.control, alt: m.alt, shift: m.shift }
}

fn blend(a: u32, b: u32, amount: f32) -> u32 {
    let mix = |shift: u32| {
        let (x, y) = ((a >> shift & 0xff) as f32, (b >> shift & 0xff) as f32);
        ((x + (y - x) * amount).round() as u32) << shift
    };
    mix(16) | mix(8) | mix(0)
}

impl TerminalView {
    pub fn new(
        terminal: Arc<Terminal>,
        wake: async_channel::Receiver<()>,
        host: Option<String>,
        shared: Entity<Shared>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let wake = cx.spawn_in(window, async move |view, cx| {
            while wake.recv().await.is_ok() {
                if view.update(cx, |view, cx| view.woke(cx)).is_err() {
                    return;
                }
            }
        });
        Self {
            terminal,
            shared,
            host,
            focus: cx.focus_handle().tab_stop(true),
            metrics: None,
            marked: None,
            find: None,
            fill: None,
            fill_dismissed: None,
            asks_password: false,
            selecting: false,
            pressed: None,
            reported: None,
            last_report: None,
            link: None,
            scroll_rest: 0.0,
            _wake: wake,
        }
    }

    /// 有新輸出。
    fn woke(&mut self, cx: &mut Context<Self>) {
        self.link = None;
        self.update_fill(cx);
        let due = self.find.as_mut().map(|find| {
            let elapsed = find.searched_at.elapsed();
            if elapsed >= SEARCH_INTERVAL {
                return Some(Duration::ZERO);
            }
            (!std::mem::replace(&mut find.pending, true)).then(|| SEARCH_INTERVAL - elapsed)
        });
        match due.flatten() {
            Some(Duration::ZERO) => self.search(false, cx),
            Some(delay) => cx
                .spawn(async move |view, cx| {
                    cx.background_executor().timer(delay).await;
                    let _ = view.update(cx, |view, cx| view.search(false, cx));
                })
                .detach(),
            None => {},
        }
        cx.notify();
    }

    fn update_fill(&mut self, cx: &mut Context<Self>) {
        let (asks, line) = {
            let st = self.terminal.lock();
            (st.asks_password(), st.absolute(st.term.grid().cursor.point.line))
        };
        self.asks_password = asks;
        if !asks {
            self.fill = None;
            self.fill_dismissed = None;
        } else if self.fill_dismissed == Some(line) {
            self.fill = None;
        } else if self.fill.is_none() {
            let items = self.shared.read(cx).store.fill_candidates(self.host.as_deref());
            if !items.is_empty() {
                self.fill = Some(Fill { items, selected: None });
            }
        }
    }

    fn dismiss_fill(&mut self, cx: &mut Context<Self>) {
        if self.fill.take().is_some() {
            let st = self.terminal.lock();
            self.fill_dismissed = Some(st.absolute(st.term.grid().cursor.point.line));
            cx.notify();
        }
    }

    fn accept_fill(&mut self, index: usize, cx: &mut Context<Self>) {
        let name = self.fill.as_ref().and_then(|f| f.items.get(index)).map(|(name, _)| name.clone());
        self.dismiss_fill(cx);
        if let Some(password) = name.and_then(|n| self.shared.read(cx).store.password(&n).cloned()) {
            self.terminal.input(password.as_bytes());
        }
    }

    // ---- 動作 ----

    pub fn is_fullscreen_program(&self) -> bool {
        self.terminal.lock().term.mode().contains(TermMode::ALT_SCREEN)
    }

    pub fn copy(&mut self, cx: &mut Context<Self>) -> bool {
        let text = self.terminal.lock().term.selection_to_string().filter(|t| !t.is_empty());
        let copied = text.is_some();
        if let Some(text) = text {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
        copied
    }

    pub fn paste(&mut self, cx: &mut Context<Self>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            let mode = *self.terminal.lock().term.mode();
            self.dismiss_fill(cx);
            self.terminal.input(&encode_paste(&text, mode));
        }
    }

    pub fn scroll_page(&mut self, up: bool, cx: &mut Context<Self>) {
        self.scroll(if up { Scroll::PageUp } else { Scroll::PageDown }, cx);
    }

    fn scroll(&mut self, by: Scroll, cx: &mut Context<Self>) {
        self.terminal.lock().term.scroll_display(by);
        self.link = None;
        cx.notify();
    }

    // ---- 搜尋 ----

    pub fn open_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.find.is_none() {
            let input = cx.new(|cx| InputState::new(window, cx).placeholder("搜尋"));
            let subscription = cx.subscribe_in(&input, window, |view, _, event, _, cx| match event {
                InputEvent::Change => view.search(true, cx),
                InputEvent::PressEnter { shift, .. } => view.step_find(!shift, cx),
                _ => {},
            });
            self.find = Some(Find {
                input,
                case_sensitive: false,
                matches: Vec::new(),
                current: 0,
                searched_at: Instant::now(),
                pending: false,
                _subscription: subscription,
            });
        }
        if let Some(find) = &self.find {
            find.input.update(cx, |input, cx| input.focus(window, cx));
        }
        cx.notify();
    }

    fn close_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.find = None;
        self.focus.focus(window, cx);
        cx.notify();
    }

    /// 重新搜尋。`jump` 時移到離畫面最近的結果，否則停在原本那一筆。
    fn search(&mut self, jump: bool, cx: &mut Context<Self>) {
        let Some(find) = &mut self.find else { return };
        let query = find.input.read(cx).value();
        let before = find.matches.get(find.current).copied();
        {
            let st = self.terminal.lock();
            find.matches = st.search(&query, find.case_sensitive);
            let bottom = st.absolute(Line(
                st.term.screen_lines() as i32 - 1 - st.term.grid().display_offset() as i32,
            ));
            let last = find.matches.len().saturating_sub(1);
            find.current = match before {
                Some(m) if !jump => {
                    find.matches.partition_point(|x| x.start < m.start).min(last)
                },
                _ => find.matches.partition_point(|x| x.start.0 <= bottom).saturating_sub(1),
            };
        }
        find.searched_at = Instant::now();
        find.pending = false;
        if jump {
            self.reveal_match();
        }
        cx.notify();
    }

    fn step_find(&mut self, next: bool, cx: &mut Context<Self>) {
        let Some(find) = &mut self.find else { return };
        let count = find.matches.len();
        if count > 0 {
            find.current = (find.current + if next { 1 } else { count - 1 }) % count;
            self.reveal_match();
        }
        cx.notify();
    }

    fn reveal_match(&self) {
        let Some(m) = self.find.as_ref().and_then(|f| f.matches.get(f.current)) else { return };
        let mut st = self.terminal.lock();
        let line = st.relative(m.start.0).0;
        let (rows, offset) = (st.term.screen_lines() as i32, st.term.grid().display_offset() as i32);
        let row = line + offset;
        if !(0..rows).contains(&row) {
            st.term.scroll_display(Scroll::Delta(rows / 2 - row));
        }
    }

    // ---- 滑鼠 ----

    /// 視窗座標對應的字元格，以及靠哪一側。
    fn cell_at(&self, position: Point<Pixels>, st: &State) -> Option<(Cell, Side, usize)> {
        let m = self.metrics?;
        let p = position - m.origin();
        let x = (p.x / m.cell.width).max(0.0);
        let column = (x as usize).min(st.term.columns() - 1);
        let side = if x - column as f32 >= 0.5 { Side::Right } else { Side::Left };
        let row = ((p.y / m.cell.height).max(0.0) as usize).min(st.term.screen_lines() - 1);
        let line = Line(row as i32 - st.term.grid().display_offset() as i32);
        Some((Cell::new(line, Column(column)), side, row))
    }

    /// 需要時把滑鼠事件交給遠端程式。按住 Shift 時由終端機處理。
    fn report_mouse(&self, kind: MouseKind, position: Point<Pixels>, m: &Modifiers) -> bool {
        if m.shift {
            return false;
        }
        let data = {
            let st = self.terminal.lock();
            let Some((cell, _, row)) = self.cell_at(position, &st) else { return false };
            encode_mouse(kind, cell.column.0, row, mods(m), *st.term.mode())
        };
        data.inspect(|d| self.terminal.report(d)).is_some()
    }

    fn mouse_down(&mut self, e: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.focus.focus(window, cx);
        cx.notify();
        let button = match e.button {
            MouseButton::Left => 0,
            MouseButton::Middle => 1,
            MouseButton::Right => 2,
            _ => return,
        };
        if self.report_mouse(MouseKind::Press(button), e.position, &e.modifiers) {
            self.reported = Some(button);
            return;
        }
        match e.button {
            MouseButton::Left => {
                let mut st = self.terminal.lock();
                let Some((cell, side, _)) = self.cell_at(e.position, &st) else { return };
                let kind = match e.click_count {
                    1 => SelectionType::Simple,
                    2 => SelectionType::Semantic,
                    _ => SelectionType::Lines,
                };
                st.term.selection = Some(Selection::new(kind, cell, side));
                self.selecting = true;
                self.pressed = (e.click_count == 1).then_some(cell);
            },
            MouseButton::Right => {
                if self.copy(cx) {
                    self.terminal.lock().term.selection = None;
                } else {
                    self.paste(cx);
                }
            },
            _ => {},
        }
    }

    fn mouse_move(&mut self, e: &MouseMoveEvent, hovered: bool, cx: &mut Context<Self>) {
        if self.selecting {
            let mut st = self.terminal.lock();
            if let Some(m) = self.metrics {
                if e.position.y < m.bounds.top() {
                    st.term.scroll_display(Scroll::Delta(1));
                } else if e.position.y > m.bounds.bottom() {
                    st.term.scroll_display(Scroll::Delta(-1));
                }
            }
            let Some((cell, side, _)) = self.cell_at(e.position, &st) else { return };
            if self.pressed.is_some_and(|p| p != cell) {
                self.pressed = None;
            }
            if let Some(selection) = &mut st.term.selection {
                selection.update(cell, side);
            }
            cx.notify();
            return;
        }
        if self.reported.is_none() && !hovered {
            if self.link.take().is_some() {
                cx.notify();
            }
            return;
        }

        let position = {
            let st = self.terminal.lock();
            self.cell_at(e.position, &st).map(|(cell, _, row)| (cell.column.0, row))
        };
        if position != self.last_report {
            self.last_report = position;
            if self.report_mouse(MouseKind::Move(self.reported), e.position, &e.modifiers) {
                return;
            }
            let link = self.link_at(e.position, cx);
            if link.is_some() || self.link.is_some() {
                self.link = link;
                cx.notify();
            }
        }
    }

    fn link_at(&self, position: Point<Pixels>, cx: &App) -> Option<Link> {
        if self.shared.read(cx).settings.url_action == UrlAction::Disabled {
            return None;
        }
        let st = self.terminal.lock();
        let (cell, ..) = self.cell_at(position, &st)?;
        st.link_at(cell).map(|(url, start, end)| Link { url, start, end })
    }

    fn mouse_up(&mut self, e: &MouseUpEvent, cx: &mut Context<Self>) {
        if let Some(button) = self.reported.take() {
            self.report_mouse(MouseKind::Release(button), e.position, &e.modifiers);
            return;
        }
        if !self.selecting || e.button != MouseButton::Left {
            return;
        }
        self.selecting = false;
        let empty = {
            let mut st = self.terminal.lock();
            let empty = st.term.selection.as_ref().is_none_or(Selection::is_empty);
            if empty {
                st.term.selection = None;
            }
            empty
        };
        if !empty {
            if self.shared.read(cx).settings.copy_on_select {
                self.copy(cx);
            }
        } else if self.pressed.take().is_some()
            && let Some(link) = self.link_at(e.position, cx)
        {
            cx.emit(ViewEvent::OpenUrl(link.url));
        }
        cx.notify();
    }

    fn wheel(&mut self, e: &ScrollEvent, cx: &mut Context<Self>) {
        let Some(m) = self.metrics else { return };
        self.scroll_rest += match e.delta {
            ScrollDelta::Pixels(p) => p.y / m.cell.height,
            ScrollDelta::Lines(p) => p.y * 3.0,
        };
        let lines = self.scroll_rest.trunc();
        self.scroll_rest -= lines;
        let lines = lines as i32;
        if lines == 0 {
            return;
        }
        let kind = if lines > 0 { MouseKind::WheelUp } else { MouseKind::WheelDown };
        let mode = *self.terminal.lock().term.mode();
        if mode.intersects(TermMode::MOUSE_MODE) && !e.modifiers.shift {
            for _ in 0..lines.abs() {
                self.report_mouse(kind, e.position, &e.modifiers);
            }
        } else if mode.contains(TermMode::ALT_SCREEN | TermMode::ALTERNATE_SCROLL) {
            let key = if lines > 0 { "up" } else { "down" };
            if let Some(data) = encode_key(key, Mods::default(), mode) {
                self.terminal.report(&data.repeat(lines.unsigned_abs() as usize));
            }
        } else {
            self.scroll(Scroll::Delta(lines), cx);
        }
    }

    // ---- 鍵盤 ----

    fn key_down(&mut self, e: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let key = &e.keystroke;
        if self.marked.is_some() || key.modifiers.platform {
            return;
        }
        if let Some(fill) = &mut self.fill {
            let last = fill.items.len() - 1;
            let handled = match (key.key.as_str(), fill.selected) {
                ("down", None) => {
                    fill.selected = Some(0);
                    true
                },
                ("down", Some(i)) => {
                    fill.selected = Some((i + 1).min(last));
                    true
                },
                ("up", Some(i)) => {
                    fill.selected = i.checked_sub(1);
                    true
                },
                ("enter", Some(i)) => {
                    self.accept_fill(i, cx);
                    true
                },
                ("escape", _) => {
                    self.dismiss_fill(cx);
                    true
                },
                _ => false,
            };
            if handled {
                cx.stop_propagation();
                cx.notify();
                return;
            }
        }

        let m = mods(&key.modifiers);
        // AltGr 在 Windows 上回報為 Ctrl+Alt，實際是要輸入字元。
        if m.ctrl && m.alt && key.key_char.is_some() {
            return;
        }
        let mode = *self.terminal.lock().term.mode();
        if let Some(data) = encode_key(&key.key, m, mode) {
            self.dismiss_fill(cx);
            self.terminal.input(&data);
            cx.stop_propagation();
        }
    }

    // ---- 繪製 ----

    fn layout(&mut self, bounds: Bounds<Pixels>, window: &mut Window, cx: &mut Context<Self>) -> Frame {
        let shared = self.shared.read(cx);
        let theme = shared.theme();
        let mark_failures = shared.settings.mark_failures;
        let font_size = px(shared.settings.font_size);
        let font = shared.terminal_font();
        let icon_font = (!icons::is_patched(&font.family)).then(|| icons::font(&font));

        let text_system = window.text_system().clone();
        let font_id = text_system.resolve_font(&font);
        let width = text_system.ch_advance(font_id, font_size).unwrap_or(font_size * 0.6);
        let content = text_system.ascent(font_id, font_size)
            + px(f32::from(text_system.descent(font_id, font_size)).abs());
        let height = window.pixel_snap(px(f32::from(content.max(font_size * 1.2)).ceil()));
        let m = Metrics { bounds, cell: size(width, height) };
        self.metrics = Some(m);

        let cols = ((bounds.size.width - PAD_LEFT - px(4.0)) / width).floor().max(2.0) as u16;
        let rows = ((bounds.size.height - PAD_TOP) / height).floor().max(1.0) as u16;
        self.terminal.resize(backend::Size { cols, rows });

        let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);
        let mut frame = Frame {
            quads: Vec::new(),
            paths: Vec::new(),
            text: Vec::new(),
            overlay: Vec::new(),
            line_height: height,
            hitbox,
            pointer: self.link.is_some(),
        };
        let focused = self.focus.is_focused(window);
        if focused {
            ime::set_password_input(window, self.asks_password);
        }

        let st = self.terminal.lock();
        let term = &st.term;
        let offset = term.grid().display_offset() as i32;
        let selection = term.selection.as_ref().and_then(|s| s.to_range(term));
        let matches = self.find.as_ref().map(|f| (&f.matches[..], f.current));

        let cursor = term.grid().cursor.point;
        let cursor_row = cursor.line.0 + offset;
        let cursor_shape = if !term.mode().contains(TermMode::SHOW_CURSOR)
            || cursor_row >= term.screen_lines() as i32
        {
            CursorShape::Hidden
        } else if focused {
            term.cursor_style().shape
        } else {
            CursorShape::HollowBlock
        };

        for row in 0..term.screen_lines() {
            let line = Line(row as i32 - offset);
            let absolute = st.absolute(line);
            let cells = &term.grid()[line];
            if mark_failures && cells[Column(0)].flags.contains(Flags::COMMAND_FAILED) {
                let mark = Bounds::new(
                    point(bounds.left() + px(3.0), m.at(row, 0).y + px(2.0)),
                    size(px(3.0), height - px(4.0)),
                );
                frame.quads.push(fill(mark, rgb_hsla(theme.error)).corner_radii(px(1.5)));
            }
            let row_matches = matches.map(|(all, current)| {
                let first = all.partition_point(|x| x.end.0 < absolute);
                (all, first, current)
            });

            let mut background: Option<(usize, usize, u32)> = None;
            let mut run = Segment::default();
            for column in 0..term.columns() {
                let cell = &cells[Column(column)];
                if cell.flags.contains(Flags::WIDE_CHAR_SPACER) {
                    continue;
                }
                let wide = cell.flags.contains(Flags::WIDE_CHAR);
                let span = if wide { 2 } else { 1 };
                let here = Cell::new(line, Column(column));

                let mut fg = theme.color(cell.fg, cell.flags.contains(Flags::BOLD));
                let mut bg = theme.color(cell.bg, false);
                if cell.flags.contains(Flags::INVERSE) {
                    std::mem::swap(&mut fg, &mut bg);
                }
                if cell.flags.contains(Flags::DIM) {
                    fg = blend(fg, bg, 0.4);
                }
                let found = row_matches.and_then(|(all, first, current)| {
                    all[first..]
                        .iter()
                        .take_while(|x| x.start.0 <= absolute)
                        .position(|x| x.start <= (absolute, column) && (absolute, column) <= x.end)
                        .map(|i| first + i == current)
                });
                match found {
                    Some(true) => (fg, bg) = (theme.background, theme.ansi[3]),
                    Some(false) => bg = blend(theme.background, theme.ansi[3], 0.3),
                    None => {},
                }
                if selection.is_some_and(|s| s.contains(here)) {
                    bg = theme.selection;
                }
                if cursor_shape == CursorShape::Block && here == cursor {
                    (fg, bg) = (theme.background, theme.cursor);
                }

                match &mut background {
                    Some((_, end, color)) if *end == column && *color == bg => *end += span,
                    slot => {
                        push_background(&mut frame, &m, row, slot.take(), theme);
                        *slot = Some((column, column + span, bg));
                    },
                }

                let linked =
                    self.link.as_ref().is_some_and(|l| l.start <= here && here <= l.end);
                let underlined = linked || cell.flags.intersects(Flags::ALL_UNDERLINES);
                let style = Style {
                    fg,
                    bold: cell.flags.contains(Flags::BOLD),
                    italic: cell.flags.contains(Flags::ITALIC),
                    underline: underlined.then(|| cell.flags.contains(Flags::UNDERCURL)),
                    strike: cell.flags.contains(Flags::STRIKEOUT),
                };
                let hidden = cell.flags.contains(Flags::HIDDEN);
                let c = if hidden || cell.c.is_control() { ' ' } else { cell.c };
                let zero = cell.zerowidth().filter(|_| !hidden);
                if c.is_ascii() && zero.is_none() {
                    run.push(column, c, style);
                } else {
                    run.flush(&mut frame, &m, row, &font, font_size, &text_system);
                    let icon_font = icon_font.as_ref().filter(|_| icons::is_icon(c));
                    if let Some(separator) = icon_font.and_then(|_| icons::separator(c)) {
                        let cell = Bounds::new(m.at(row, column), m.cell);
                        frame.paths.extend(separator.path(cell).map(|p| (p, rgb_hsla(fg))));
                        continue;
                    }
                    let (font, font_size, style) = match icon_font {
                        // 圖示約兩格寬：後面是空白就用原尺寸，否則縮到自己的格子內。
                        Some(font) => {
                            let next = column + span;
                            let roomy = next < term.columns()
                                && matches!(cells[Column(next)].c, ' ' | '\0');
                            let room = if roomy { width * (span + 1) as f32 } else { width * span as f32 };
                            (font, font_size.min(room), Style { bold: false, italic: false, ..style })
                        },
                        None => (&font, font_size, style),
                    };
                    // 中文等字元逐格放置，寬度不合也不會讓後面的文字位移。
                    run.push(column, c, style);
                    run.text.extend(zero.into_iter().flatten());
                    run.extend_last(style);
                    run.single = true;
                    run.flush(&mut frame, &m, row, font, font_size, &text_system);
                }
            }
            push_background(&mut frame, &m, row, background, theme);
            run.flush(&mut frame, &m, row, &font, font_size, &text_system);
        }

        // 游標、組字內容與捲動位置。
        let at = m.at(cursor_row.max(0) as usize, cursor.column.0);
        let wide = term.grid()[cursor.line][cursor.column].flags.contains(Flags::WIDE_CHAR);
        let cursor_width = if wide { width * 2.0 } else { width };
        let color = rgb_hsla(theme.cursor);
        if let Some(marked) = self.marked.as_ref().filter(|m| !m.is_empty()) {
            let style = TextRun {
                len: marked.len(),
                font: font.clone(),
                color: rgb_hsla(theme.foreground),
                background_color: None,
                underline: Some(UnderlineStyle { thickness: px(1.0), color: Some(color), wavy: false }),
                strikethrough: None,
            };
            let shaped = text_system.shape_line(marked.clone().into(), font_size, &[style], None);
            // 靠近右緣時往左移，讓組字內容完整顯示。
            let x = at.x.min(bounds.right() - shaped.width - px(4.0)).max(m.origin().x);
            let at = point(x, at.y);
            frame.quads.push(fill(
                Bounds::new(at, size(shaped.width, height)),
                rgb_hsla(theme.hover),
            ));
            frame.text.push((at, shaped));
        } else {
            let cell = Bounds::new(at, size(cursor_width, height));
            match cursor_shape {
                CursorShape::Beam => frame
                    .overlay
                    .push(fill(Bounds::new(at, size(px(2.0), height)), color)),
                CursorShape::Underline => frame.overlay.push(fill(
                    Bounds::new(at + point(px(0.0), height - px(2.0)), size(cursor_width, px(2.0))),
                    color,
                )),
                CursorShape::HollowBlock => {
                    frame.overlay.push(outline(cell, color, BorderStyle::Solid));
                },
                CursorShape::Block | CursorShape::Hidden => {},
            }
        }
        if offset > 0 {
            let total = term.total_lines() as f32;
            let track = f32::from(bounds.size.height);
            let length = (track * term.screen_lines() as f32 / total).max(24.0);
            let progress = 1.0 - offset as f32 / term.history_size() as f32;
            let thumb = Bounds::new(
                point(bounds.right() - px(5.0), bounds.top() + px((track - length) * progress)),
                size(px(3.0), px(length)),
            );
            frame.overlay.push(
                fill(thumb, rgb_hsla(theme.muted).opacity(0.6)).corner_radii(px(1.5)),
            );
        }
        frame
    }

    fn cursor_bounds(&self) -> Option<Bounds<Pixels>> {
        let m = self.metrics?;
        let st = self.terminal.lock();
        let cursor = st.term.grid().cursor.point;
        let row = cursor.line.0 + st.term.grid().display_offset() as i32;
        Some(Bounds::new(m.at(row.max(0) as usize, cursor.column.0), m.cell))
    }

    fn render_find(&self, find: &Find, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let empty = find.input.read(cx).value().is_empty();
        let count = if empty {
            String::new()
        } else if find.matches.is_empty() {
            "沒有結果".into()
        } else {
            format!("{}/{}", find.current + 1, find.matches.len())
        };
        let icon = |id: &'static str, icon: IconName, tip: &'static str| {
            Button::new(id).ghost().small().icon(Icon::new(icon)).tooltip(tip).accessibility_label(tip)
        };
        h_flex()
            .absolute()
            .top_2()
            .right_4()
            .p_1()
            .gap_1()
            .occlude()
            .rounded(cx.theme().radius_lg)
            .border_1()
            .border_color(cx.theme().border)
            .bg(cx.theme().popover)
            .capture_action(cx.listener(|view, _: &Escape, window, cx| {
                view.close_find(window, cx);
                cx.stop_propagation();
            }))
            .child(div().w(rems(13.0)).child(Input::new(&find.input).small()))
            .child(
                div()
                    .min_w(rems(4.0))
                    .text_xs()
                    .text_center()
                    .text_color(cx.theme().muted_foreground)
                    .child(count),
            )
            .child(
                icon("find-case", IconName::CaseSensitive, "區分大小寫")
                    .toggled(find.case_sensitive)
                    .when(find.case_sensitive, |b| b.text_color(cx.theme().link))
                    .on_click(cx.listener(|view, _, _, cx| {
                        if let Some(find) = &mut view.find {
                            find.case_sensitive = !find.case_sensitive;
                        }
                        view.search(true, cx);
                    })),
            )
            .child(
                icon("find-previous", IconName::ChevronUp, "上一個（Shift+Enter）")
                    .on_click(cx.listener(|view, _, _, cx| view.step_find(false, cx))),
            )
            .child(
                icon("find-next", IconName::ChevronDown, "下一個（Enter）")
                    .on_click(cx.listener(|view, _, _, cx| view.step_find(true, cx))),
            )
            .child(
                icon("find-close", IconName::X, "關閉（Esc）")
                    .on_click(cx.listener(|view, _, window, cx| view.close_find(window, cx))),
            )
    }

    fn render_fill(&self, fill: &Fill, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let m = self.metrics?;
        let cursor = self.cursor_bounds()?;
        let rem = f32::from(cx.theme().font_size);
        let row = px(rem * 1.75);
        let shown = fill.items.len().min(6) as f32;
        let (width, height) = (px(rem * 17.0), row * shown + px(rem * 2.0 + 10.0));
        let local = cursor.origin - m.bounds.origin;
        let below = local.y + m.cell.height + px(4.0);
        let top = if below + height > m.bounds.size.height {
            (local.y - height - px(4.0)).max(px(0.0))
        } else {
            below
        };
        let left = local.x.min(m.bounds.size.width - width - px(8.0)).max(px(0.0));
        Some(
            v_flex()
                .absolute()
                .left(left)
                .top(top)
                .w(width)
                .p_1()
                .occlude()
                .rounded(cx.theme().radius_lg)
                .border_1()
                .border_color(cx.theme().border)
                .bg(cx.theme().popover)
                .text_sm()
                .child(
                    v_flex().id("fill-list").max_h(row * 6.0).overflow_y_scroll().children(
                        fill.items.iter().enumerate().map(|(i, (name, user))| {
                            h_flex()
                                .id(("fill", i))
                                .h(row)
                                .flex_none()
                                .px_2()
                                .gap_2()
                                .rounded(cx.theme().radius)
                                .cursor_pointer()
                                .hover(|s| s.bg(cx.theme().accent))
                                .when(fill.selected == Some(i), |s| {
                                    s.bg(cx.theme().primary)
                                        .text_color(cx.theme().primary_foreground)
                                })
                                .child(Icon::new(IconName::KeyRound).small())
                                .child(div().flex_1().truncate().child(name.clone()))
                                .child(div().max_w(rems(7.0)).truncate().text_xs().child(user.clone()))
                                .on_click(cx.listener(move |view, _, window, cx| {
                                    view.accept_fill(i, cx);
                                    view.focus.focus(window, cx);
                                }))
                        }),
                    ),
                )
                .child(
                    div()
                        .px_2()
                        .pt_1()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child("↓ 選擇   Enter 填入   Esc 關閉"),
                ),
        )
    }
}

#[derive(Clone, Copy, PartialEq)]
struct Style {
    fg: u32,
    bold: bool,
    italic: bool,
    /// `Some(true)` 為波浪底線。
    underline: Option<bool>,
    strike: bool,
}

/// 同一行中可以一次排版的連續文字。
#[derive(Default)]
struct Segment {
    start: usize,
    text: String,
    runs: Vec<(usize, Style)>,
    /// 單一字元，不套用固定寬度。
    single: bool,
}

impl Segment {
    fn push(&mut self, column: usize, c: char, style: Style) {
        if self.text.is_empty() {
            self.start = column;
        }
        self.text.push(c);
        match self.runs.last_mut() {
            Some((len, last)) if *last == style => *len += c.len_utf8(),
            _ => self.runs.push((c.len_utf8(), style)),
        }
    }

    /// 附加零寬字元後，讓樣式涵蓋全部文字。
    fn extend_last(&mut self, style: Style) {
        self.runs = vec![(self.text.len(), style)];
    }

    fn flush(
        &mut self,
        frame: &mut Frame,
        m: &Metrics,
        row: usize,
        font: &Font,
        font_size: Pixels,
        text_system: &WindowTextSystem,
    ) {
        let Self { start, text, runs, single } = std::mem::take(self);
        let decorated = runs.iter().any(|(_, s)| s.underline.is_some() || s.strike);
        if !decorated && text.bytes().all(|b| b == b' ') {
            return;
        }
        let runs: Vec<TextRun> = runs
            .into_iter()
            .map(|(len, s)| {
                let color = rgb_hsla(s.fg);
                TextRun {
                    len,
                    font: Font {
                        weight: if s.bold { FontWeight::BOLD } else { FontWeight::NORMAL },
                        style: if s.italic { FontStyle::Italic } else { FontStyle::Normal },
                        ..font.clone()
                    },
                    color,
                    background_color: None,
                    underline: s.underline.map(|wavy| UnderlineStyle {
                        thickness: px(1.0),
                        color: Some(color),
                        wavy,
                    }),
                    strikethrough: s
                        .strike
                        .then_some(StrikethroughStyle { thickness: px(1.0), color: Some(color) }),
                }
            })
            .collect();
        let force = (!single).then_some(m.cell.width);
        let shaped = text_system.shape_line(text.into(), font_size, &runs, force);
        frame.text.push((m.at(row, start), shaped));
    }
}

fn push_background(
    frame: &mut Frame,
    m: &Metrics,
    row: usize,
    span: Option<(usize, usize, u32)>,
    theme: &TermTheme,
) {
    if let Some((start, end, color)) = span
        && color != theme.background
    {
        let bounds = Bounds::from_corners(m.at(row, start), m.at(row + 1, end));
        frame.quads.push(fill(bounds, rgb_hsla(color)));
    }
}

impl Render for TerminalView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.shared.read(cx).theme();
        let (prepaint, paint) = (cx.entity(), cx.entity());
        let screen = canvas(
            move |bounds, window, cx| prepaint.update(cx, |view, cx| view.layout(bounds, window, cx)),
            move |bounds, frame, window, cx| paint_frame(&paint, bounds, frame, window, cx),
        )
        .size_full();

        div()
            .id("terminal")
            .key_context("Terminal")
            .track_focus(&self.focus)
            .relative()
            .size_full()
            .overflow_hidden()
            .bg(rgb(theme.background))
            .on_key_down(cx.listener(Self::key_down))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::mouse_down))
            .on_mouse_down(MouseButton::Middle, cx.listener(Self::mouse_down))
            .on_mouse_down(MouseButton::Right, cx.listener(Self::mouse_down))
            .on_scroll(cx.listener(|view, e, _, cx| view.wheel(e, cx)))
            .child(screen)
            .children(self.fill.as_ref().and_then(|f| self.render_fill(f, cx)))
            .children(self.find.as_ref().map(|f| self.render_find(f, cx)))
    }
}

fn paint_frame(
    view: &Entity<TerminalView>,
    bounds: Bounds<Pixels>,
    frame: Frame,
    window: &mut Window,
    cx: &mut App,
) {
    stats::frame();
    window.with_content_mask(Some(ContentMask { bounds }), |window| {
        for quad in frame.quads {
            window.paint_quad(quad);
        }
        for (path, color) in frame.paths {
            window.paint_path(path, color);
        }
        for (at, line) in frame.text {
            if let Err(e) = line.paint(at, frame.line_height, TextAlign::Left, None, window, cx) {
                log::warn!("無法繪製文字：{e:#}");
            }
        }
        for quad in frame.overlay {
            window.paint_quad(quad);
        }
    });

    let style = if frame.pointer { CursorStyle::PointingHand } else { CursorStyle::IBeam };
    window.set_cursor_style(style, &frame.hitbox);
    let focus = view.read(cx).focus.clone();
    window.handle_input(&focus, ElementInputHandler::new(bounds, view.clone()), cx);

    // 拖曳選取時游標可能離開畫面，所以監聽整個視窗。
    let target = view.downgrade();
    let hitbox = frame.hitbox.clone();
    window.on_mouse_event(move |e: &MouseMoveEvent, phase, window, cx| {
        if phase == DispatchPhase::Bubble {
            let hovered = hitbox.is_hovered(window);
            let _ = target.update(cx, |view, cx| view.mouse_move(e, hovered, cx));
        }
    });
    let target = view.downgrade();
    window.on_mouse_event(move |e: &MouseUpEvent, phase, _, cx| {
        if phase == DispatchPhase::Bubble {
            let _ = target.update(cx, |view, cx| view.mouse_up(e, cx));
        }
    });
}

impl EntityInputHandler for TerminalView {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        adjusted: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let units: Vec<u16> = self.marked.as_ref()?.encode_utf16().collect();
        let range = range.start.min(units.len())..range.end.min(units.len());
        adjusted.replace(range.clone());
        Some(String::from_utf16_lossy(units.get(range)?))
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let end = self.marked.as_ref().map_or(0, |m| m.encode_utf16().count());
        Some(UTF16Selection { range: end..end, reversed: false })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.marked.as_ref().map(|m| 0..m.encode_utf16().count())
    }

    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        ime::log(|| "unmark".into());
        self.marked = None;
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // 可能是密碼，紀錄中只留長度。
        ime::log(|| format!("commit {} 個字元", text.chars().count()));
        self.marked = None;
        if !text.is_empty() {
            self.dismiss_fill(cx);
            self.terminal.input(text.replace('\n', "\r").as_bytes());
        }
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        text: &str,
        _: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        ime::log(|| format!("preedit {text:?}"));
        self.marked = (!text.is_empty()).then(|| text.to_owned());
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        _: Range<usize>,
        _: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let bounds = self.cursor_bounds();
        ime::log(|| format!("cursor {bounds:?}"));
        bounds
    }

    fn character_index_for_point(
        &mut self,
        _: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        None
    }
}
