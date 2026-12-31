//! 把按鍵、貼上內容與滑鼠事件編碼成終端機的位元組。

use alacritty_terminal::term::TermMode;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Mods {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
}

impl Mods {
    fn code(self) -> u8 {
        1 + self.shift as u8 + 2 * self.alt as u8 + 4 * self.ctrl as u8
    }

    fn any(self) -> bool {
        self.ctrl || self.alt || self.shift
    }
}

/// 特殊鍵與控制組合鍵。一般文字回傳 `None`，由輸入法路徑處理。
pub fn encode_key(key: &str, mods: Mods, mode: TermMode) -> Option<Vec<u8>> {
    let app_cursor = mode.contains(TermMode::APP_CURSOR);
    let code = mods.code();
    let csi = |last: char| {
        if mods.any() {
            format!("\x1b[1;{code}{last}")
        } else if app_cursor {
            format!("\x1bO{last}")
        } else {
            format!("\x1b[{last}")
        }
    };
    let tilde = |n: u8| if mods.any() { format!("\x1b[{n};{code}~") } else { format!("\x1b[{n}~") };
    let alt = |s: &str| if mods.alt { format!("\x1b{s}") } else { s.to_owned() };

    let text = match key {
        "enter" => alt("\r"),
        "tab" if mods.shift => "\x1b[Z".into(),
        "tab" => alt("\t"),
        "escape" => alt("\x1b"),
        "backspace" if mods.ctrl => alt("\x08"),
        "backspace" => alt("\x7f"),
        "up" => csi('A'),
        "down" => csi('B'),
        "right" => csi('C'),
        "left" => csi('D'),
        "home" => csi('H'),
        "end" => csi('F'),
        "insert" => tilde(2),
        "delete" => tilde(3),
        "pageup" => tilde(5),
        "pagedown" => tilde(6),
        "f1" | "f2" | "f3" | "f4" => {
            let last = b"PQRS"[(key.as_bytes()[1] - b'1') as usize] as char;
            if mods.any() { format!("\x1b[1;{code}{last}") } else { format!("\x1bO{last}") }
        },
        "f5" => tilde(15),
        "f6" => tilde(17),
        "f7" => tilde(18),
        "f8" => tilde(19),
        "f9" => tilde(20),
        "f10" => tilde(21),
        "f11" => tilde(23),
        "f12" => tilde(24),
        "space" if mods.ctrl => alt("\0"),
        _ if mods.ctrl => {
            let mut chars = key.chars();
            let c = chars.next().filter(|_| chars.next().is_none())?;
            let byte = match c.to_ascii_lowercase() {
                c @ 'a'..='z' => c as u8 - b'a' + 1,
                '@' | '2' | ' ' => 0,
                '[' | '3' => 27,
                '\\' | '4' => 28,
                ']' | '5' => 29,
                '^' | '6' => 30,
                '_' | '-' | '/' | '7' => 31,
                '?' | '8' => 127,
                _ => return None,
            };
            alt(&(byte as char).to_string())
        },
        _ if mods.alt && key.chars().count() == 1 => {
            let key = if mods.shift { key.to_uppercase() } else { key.to_owned() };
            format!("\x1b{key}")
        },
        _ => return None,
    };
    Some(text.into_bytes())
}

/// 貼上內容。bracketed paste 時移除會提前結束貼上的控制碼。
pub fn encode_paste(text: &str, mode: TermMode) -> Vec<u8> {
    let text = text.replace("\r\n", "\r").replace('\n', "\r");
    if mode.contains(TermMode::BRACKETED_PASTE) {
        // ESC 與 C1 CSI 全部移除，內容中就不可能組成 `ESC [ 201 ~`。
        let clean = text.replace(['\x1b', '\u{9b}'], "");
        format!("\x1b[200~{clean}\x1b[201~").into_bytes()
    } else {
        text.into_bytes()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MouseKind {
    Press(u8),
    Release(u8),
    /// 移動；按住的按鍵（若有）。
    Move(Option<u8>),
    WheelUp,
    WheelDown,
}

/// 滑鼠回報。目前的模式不需要這個事件時回傳 `None`。欄與列從 0 起算。
pub fn encode_mouse(
    kind: MouseKind,
    column: usize,
    line: usize,
    mods: Mods,
    mode: TermMode,
) -> Option<Vec<u8>> {
    if !mode.intersects(TermMode::MOUSE_MODE) {
        return None;
    }
    let button = match kind {
        MouseKind::Press(b) | MouseKind::Release(b) => b,
        MouseKind::Move(Some(b)) if mode.intersects(TermMode::MOUSE_DRAG | TermMode::MOUSE_MOTION) => {
            32 + b
        },
        MouseKind::Move(None) if mode.contains(TermMode::MOUSE_MOTION) => 32 + 3,
        MouseKind::Move(_) => return None,
        MouseKind::WheelUp => 64,
        MouseKind::WheelDown => 65,
    } + 4 * mods.shift as u8
        + 8 * mods.alt as u8
        + 16 * mods.ctrl as u8;

    let released = matches!(kind, MouseKind::Release(_));
    if mode.contains(TermMode::SGR_MOUSE) {
        let last = if released { 'm' } else { 'M' };
        return Some(format!("\x1b[<{button};{};{}{last}", column + 1, line + 1).into_bytes());
    }

    let button = if released { 3 + (button & 0b1_1100) } else { button };
    let mut out = vec![0x1b, b'[', b'M', 32 + button];
    for position in [column, line] {
        let value = position + 33;
        if mode.contains(TermMode::UTF8_MOUSE) && value < 2048 {
            out.extend(char::from_u32(value as u32)?.to_string().bytes());
        } else {
            out.push(u8::try_from(value).ok()?);
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const NONE: Mods = Mods { ctrl: false, alt: false, shift: false };
    const CTRL: Mods = Mods { ctrl: true, ..NONE };

    fn key(k: &str, mods: Mods, mode: TermMode) -> Option<String> {
        encode_key(k, mods, mode).map(|b| String::from_utf8(b).unwrap())
    }

    #[test]
    fn cursor_keys_follow_the_mode() {
        let plain = TermMode::empty();
        assert_eq!(key("up", NONE, plain).unwrap(), "\x1b[A");
        assert_eq!(key("up", NONE, TermMode::APP_CURSOR).unwrap(), "\x1bOA");
        assert_eq!(key("up", CTRL, TermMode::APP_CURSOR).unwrap(), "\x1b[1;5A");
        assert_eq!(key("delete", NONE, plain).unwrap(), "\x1b[3~");
        assert_eq!(key("f1", NONE, plain).unwrap(), "\x1bOP");
        assert_eq!(key("f5", Mods { shift: true, ..NONE }, plain).unwrap(), "\x1b[15;2~");
    }

    #[test]
    fn control_and_alt_combinations() {
        let m = TermMode::empty();
        assert_eq!(key("c", CTRL, m).unwrap(), "\x03");
        assert_eq!(key("space", CTRL, m).unwrap(), "\0");
        assert_eq!(key("[", CTRL, m).unwrap(), "\x1b");
        assert_eq!(key("b", Mods { alt: true, ..NONE }, m).unwrap(), "\x1bb");
        assert_eq!(key("tab", Mods { shift: true, ..NONE }, m).unwrap(), "\x1b[Z");
        assert_eq!(key("a", NONE, m), None);
    }

    #[test]
    fn paste_cannot_end_the_bracket_early() {
        let mode = TermMode::BRACKETED_PASTE;
        let out = String::from_utf8(encode_paste("a\x1b[201~\nrm\x1b\x1b[201~[201~", mode)).unwrap();
        assert_eq!(out.matches("\x1b[201~").count(), 1);
        assert!(out.starts_with("\x1b[200~") && out.ends_with("\x1b[201~"));
        assert_eq!(encode_paste("a\r\nb\n", TermMode::empty()), b"a\rb\r");
    }

    #[test]
    fn mouse_reports() {
        let click = TermMode::MOUSE_REPORT_CLICK | TermMode::SGR_MOUSE;
        let run = |k, mode| encode_mouse(k, 4, 9, NONE, mode).map(|b| String::from_utf8(b).unwrap());
        assert_eq!(run(MouseKind::Press(0), click).unwrap(), "\x1b[<0;5;10M");
        assert_eq!(run(MouseKind::Release(2), click).unwrap(), "\x1b[<2;5;10m");
        assert_eq!(run(MouseKind::Move(None), click), None);
        assert_eq!(run(MouseKind::Move(None), click | TermMode::MOUSE_MOTION).unwrap(), "\x1b[<35;5;10M");
        assert_eq!(run(MouseKind::WheelUp, TermMode::empty()), None);
        assert_eq!(
            encode_mouse(MouseKind::Press(0), 0, 0, NONE, TermMode::MOUSE_REPORT_CLICK).unwrap(),
            b"\x1b[M !!"
        );
        assert_eq!(encode_mouse(MouseKind::Press(0), 500, 0, NONE, TermMode::MOUSE_REPORT_CLICK), None);
    }
}
