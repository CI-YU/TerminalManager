//! 從輸出中挑出 shell integration（OSC 133）與程式私有（OSC 7000）的標記。
//!
//! 其他控制碼原封不動，交給終端核心處理。

const PREFIXES: [&[u8]; 2] = [b"\x1b]133;", b"\x1b]7000;"];
/// 標記不會超過這個長度；超過就當成一般輸出。
const MAX_MARK: usize = 4096;

#[derive(Debug, PartialEq, Eq)]
pub enum Piece {
    Text(Vec<u8>),
    /// OSC 133 的參數，例如 `D;0`。
    Shell(String),
    /// OSC 7000 的參數。
    Private(String),
}

#[derive(Default)]
pub struct Scanner {
    pending: Vec<u8>,
}

impl Scanner {
    pub fn feed(&mut self, input: &[u8]) -> Vec<Piece> {
        let mut data = std::mem::take(&mut self.pending);
        data.extend_from_slice(input);

        let mut pieces = Vec::new();
        let (mut text_start, mut i) = (0, 0);
        while let Some(offset) = data[i..].iter().position(|&b| b == 0x1b) {
            let esc = i + offset;
            let rest = &data[esc..];
            let Some(which) = PREFIXES.iter().position(|p| rest.starts_with(p)) else {
                if PREFIXES.iter().any(|p| p.starts_with(rest)) {
                    // 序列在這裡被切斷，等下一批資料。
                    push_text(&mut pieces, &data[text_start..esc]);
                    self.pending = rest.to_vec();
                    return pieces;
                }
                i = esc + 1;
                continue;
            };

            let start = PREFIXES[which].len();
            match terminator(&rest[start..]) {
                Some((end, len)) => {
                    push_text(&mut pieces, &data[text_start..esc]);
                    let body = String::from_utf8_lossy(&rest[start..start + end]).into_owned();
                    pieces.push(if which == 0 { Piece::Shell(body) } else { Piece::Private(body) });
                    i = esc + start + end + len;
                    text_start = i;
                },
                None if rest.len() > MAX_MARK => i = esc + 1,
                None => {
                    push_text(&mut pieces, &data[text_start..esc]);
                    self.pending = rest.to_vec();
                    return pieces;
                },
            }
        }
        push_text(&mut pieces, &data[text_start..]);
        pieces
    }
}

fn push_text(pieces: &mut Vec<Piece>, text: &[u8]) {
    if !text.is_empty() {
        pieces.push(Piece::Text(text.to_vec()));
    }
}

/// 找出結尾（BEL 或 `ESC \`）的位置與長度。
fn terminator(data: &[u8]) -> Option<(usize, usize)> {
    data.iter().enumerate().find_map(|(i, &b)| match b {
        0x07 => Some((i, 1)),
        0x1b if data.get(i + 1) == Some(&b'\\') => Some((i, 2)),
        _ => None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(s: &str) -> Piece {
        Piece::Text(s.into())
    }

    #[test]
    fn splits_marks_from_text() {
        let got = Scanner::default().feed(b"a\x1b]133;D;1\x07b\x1b]7000;ready\x1b\\c");
        let want =
            [text("a"), Piece::Shell("D;1".into()), text("b"), Piece::Private("ready".into()), text("c")];
        assert_eq!(got, want);
    }

    #[test]
    fn marks_survive_any_chunking() {
        let input = b"x\x1b[31my\x1b]133;A\x07z\x1b]0;title\x07";
        for cut in 0..input.len() {
            let mut s = Scanner::default();
            let mut all = s.feed(&input[..cut]);
            all.extend(s.feed(&input[cut..]));
            let marks = all.iter().filter(|p| **p == Piece::Shell("A".into())).count();
            let rest: Vec<u8> = all
                .into_iter()
                .filter_map(|p| if let Piece::Text(t) = p { Some(t) } else { None })
                .flatten()
                .collect();
            assert_eq!(marks, 1, "cut {cut}");
            assert_eq!(rest, b"x\x1b[31myz\x1b]0;title\x07", "cut {cut}");
        }
    }

    #[test]
    fn endless_mark_becomes_text() {
        let mut s = Scanner::default();
        let mut data = b"\x1b]133;".to_vec();
        data.extend(vec![b'a'; MAX_MARK + 1]);
        assert_eq!(s.feed(&data), [Piece::Text(data)]);
    }
}
