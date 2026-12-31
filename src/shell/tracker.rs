//! 追蹤指令列在終端機中的位置，負責即時變色與失敗標記。
//!
//! 顏色直接寫進字元格，因此捲動、換行後仍跟著文字。

use alacritty_terminal::{
    Term,
    grid::Dimensions,
    index::{Column, Line, Point},
    term::{TermMode, cell::Flags},
    vte::ansi::{Color, NamedColor, Rgb},
};

use super::{
    lexer::{Class, classify},
    prompt::looks_like_prompt,
};

/// 以幾乎不會出現的顏色值代表分類，畫面繪製時再換成主題的顏色。
pub fn class_color(class: Class) -> Color {
    Color::Spec(Rgb { r: 1, g: 2, b: class as u8 })
}

pub fn color_class(color: Color) -> Option<Class> {
    match color {
        Color::Spec(Rgb { r: 1, g: 2, b }) => Class::ALL.get(b as usize).copied(),
        _ => None,
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Phase {
    #[default]
    Idle,
    Typing,
    /// 已按 Enter，但遠端的回顯可能還沒到齊。
    Submitted,
}

#[derive(Debug, Default)]
pub struct Tracker {
    phase: Phase,
    /// 指令開始的位置：累計行號與欄。
    start: Option<(u64, usize)>,
    /// 執行中的指令，等待離開碼。
    running: Option<(u64, usize)>,
    /// 收過 OSC 133，不再依外觀猜測提示字元。
    integrated: bool,
}

/// 指令列的一個字元與所在的字元格；換行沒有對應的格子。
struct Typed {
    c: char,
    cell: Option<Point>,
}

fn absolute<T>(term: &Term<T>, line: Line) -> u64 {
    (term.grid().scrolled() as i64 + i64::from(line.0)).max(0) as u64
}

fn relative<T>(term: &Term<T>, line: u64) -> Option<Line> {
    let line = i32::try_from(line as i64 - term.grid().scrolled() as i64).ok()?;
    (line >= term.topmost_line().0 && line <= term.bottommost_line().0).then_some(Line(line))
}

/// 某一行中 `end` 欄之前的文字。
pub fn line_text<T>(term: &Term<T>, line: Line, end: usize) -> String {
    let row = &term.grid()[line];
    (0..end.min(term.columns()))
        .map(|c| &row[Column(c)])
        .filter(|cell| !cell.flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER))
        .map(|cell| cell.c)
        .collect()
}

fn wraps<T>(term: &Term<T>, line: Line) -> bool {
    term.grid()[line][term.last_column()].flags.contains(Flags::WRAPLINE)
}

impl Tracker {
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// 欄數改變後文字重新折行，原本記下的位置不再有效。
    pub fn invalidate(&mut self) {
        self.phase = Phase::Idle;
        self.start = None;
        self.running = None;
    }

    pub fn is_integrated(&self) -> bool {
        self.integrated
    }

    /// 處理 OSC 133 標記。
    pub fn mark<T>(&mut self, term: &mut Term<T>, mark: &str) {
        self.integrated = true;
        let mut parts = mark.split(';');
        match parts.next() {
            Some("B") => self.begin(term),
            Some("C") => self.phase = Phase::Idle,
            Some("D") => {
                let failed = parts.next().is_some_and(|code| !code.is_empty() && code != "0");
                if let Some((line, column)) = self.running.take()
                    && failed
                    && let Some(line) = relative(term, line)
                    && !self.typed(term, (line, column), true).iter().all(|t| t.c.is_whitespace())
                {
                    term.grid_mut()[line][Column(0)].flags.insert(Flags::COMMAND_FAILED);
                }
                self.phase = Phase::Idle;
            },
            _ => {},
        }
    }

    fn begin<T>(&mut self, term: &Term<T>) {
        let cursor = term.grid().cursor.point;
        self.phase = Phase::Typing;
        self.start = Some((absolute(term, cursor.line), cursor.column.0));
    }

    /// 使用者輸入送出前呼叫。按下 Enter 時回傳指令文字。
    pub fn before_input<T>(&mut self, term: &Term<T>, data: &[u8]) -> Option<String> {
        if term.mode().contains(TermMode::ALT_SCREEN) {
            self.phase = Phase::Idle;
            return None;
        }
        // Ctrl+C、Ctrl+L 之後提示字元會出現在別處。
        if !self.integrated && (data == b"\x03" || data == b"\x0c") {
            self.phase = Phase::Idle;
            return None;
        }
        if self.phase != Phase::Typing && !self.integrated && data.first().is_some_and(|b| *b >= b' ')
        {
            let cursor = term.grid().cursor.point;
            if looks_like_prompt(&line_text(term, cursor.line, cursor.column.0)) {
                self.begin(term);
            }
        }
        if data != b"\r" || self.phase != Phase::Typing {
            return None;
        }

        let command = self.command(term)?;
        let continued = command.chars().rev().take_while(|c| *c == '\\').count() % 2 == 1;
        if !continued {
            self.phase = Phase::Submitted;
            self.running = self.start;
        }
        Some(command)
    }

    fn command<T>(&self, term: &Term<T>) -> Option<String> {
        let (line, column) = self.start?;
        let text = self.typed(term, (relative(term, line)?, column), false);
        Some(text.iter().map(|t| t.c).collect::<String>().trim_end().to_owned())
    }

    /// 游標之下還有幾行屬於目前的指令。
    pub fn lines_below_cursor<T>(&self, term: &Term<T>) -> usize {
        let mut line = term.grid().cursor.point.line;
        let mut count = 0;
        while line < term.bottommost_line() && wraps(term, line) {
            line += 1;
            count += 1;
        }
        count
    }

    /// 讀出指令列的字元。`one_line` 時只讀第一個邏輯行。
    fn typed<T>(&self, term: &Term<T>, start: (Line, usize), one_line: bool) -> Vec<Typed> {
        let mut out = Vec::new();
        let cursor = term.grid().cursor.point.line;
        let (mut line, mut column) = start;
        loop {
            let wrapped = wraps(term, line);
            let row = &term.grid()[line];
            let mut cells: Vec<Typed> = (column..term.columns())
                .map(|c| (c, &row[Column(c)]))
                .filter(|(_, cell)| {
                    !cell.flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
                })
                .map(|(c, cell)| Typed { c: cell.c, cell: Some(Point::new(line, Column(c))) })
                .collect();
            if !wrapped {
                let len = cells.iter().rposition(|t| t.c != ' ').map_or(0, |i| i + 1);
                cells.truncate(len);
            }
            out.append(&mut cells);

            line += 1;
            column = 0;
            if line > term.bottommost_line() || (!wrapped && (one_line || line > cursor)) {
                return out;
            }
            if !wrapped {
                out.push(Typed { c: '\n', cell: None });
                // 略過接續行的提示字元 `> `。
                if line_text(term, line, 2) == "> " {
                    column = 2;
                }
            }
        }
    }

    /// 為目前的指令列上色。遠端已自行上色時不覆蓋。
    pub fn colorize<T>(&self, term: &mut Term<T>) {
        if self.phase == Phase::Idle || term.mode().contains(TermMode::ALT_SCREEN) {
            return;
        }
        let Some((line, column)) = self.start else { return };
        let Some(line) = relative(term, line) else { return };
        let typed = self.typed(term, (line, column), self.phase == Phase::Submitted);

        let default = Color::Named(NamedColor::Foreground);
        let ours = |c: Color| c == default || color_class(c).is_some();
        let foreign = typed
            .iter()
            .filter_map(|t| t.cell.filter(|_| t.c != ' '))
            .any(|p| !ours(term.grid()[p].fg));

        let text: Vec<char> = typed.iter().map(|t| t.c).collect();
        let classes = classify(&text);
        for (t, class) in typed.iter().zip(classes) {
            let Some(point) = t.cell else { continue };
            let current = term.grid()[point].fg;
            let color = class.filter(|_| !foreign).map_or(default, class_color);
            // 歷史中的行可能比畫面窄，超出的部分必定是空白。
            if current != color && ours(current) && point.column.0 < term.grid()[point.line].len() {
                term.grid_mut()[point].fg = color;
            }
        }
    }
}
