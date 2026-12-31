//! `cat <檔案>` 的攔截與語法著色。
//!
//! 遠端以 `base64` 輸出檔案並加上 OSC 7000 標記，本機解碼後以 syntect 著色。

use std::{
    sync::LazyLock,
    time::{Duration, Instant},
};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use syntect::{easy::HighlightLines, highlighting::FontStyle, parsing::SyntaxSet};
use two_face::theme::EmbeddedThemeName;

use crate::{settings::ThemeName, shell::integration::ShellKind};

pub const MAX_BYTES: usize = 4 * 1024 * 1024;
pub const TIMEOUT: Duration = Duration::from_secs(15);
const HIGHLIGHT_BUDGET: Duration = Duration::from_millis(1500);

/// 解析單純的 `cat <單一檔案>`；其他寫法一律回傳 `None`，照原樣執行。
pub fn parse(command: &str) -> Option<String> {
    let rest = command.trim().strip_prefix("cat")?;
    if !rest.starts_with([' ', '\t']) {
        return None;
    }
    let rest = rest.trim();

    let mut path = String::new();
    let mut chars = rest.chars();
    let mut quote = None;
    while let Some(c) = chars.next() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some('\''), c) => path.push(c),
            (_, '$' | '`' | '\n') => return None,
            (Some(_), '\\') => match chars.next()? {
                c @ ('"' | '\\' | '$' | '`') => path.push(c),
                c => path.extend(['\\', c]),
            },
            (Some(_), c) => path.push(c),
            (None, '\'' | '"') => quote = Some(c),
            (None, '\\') => path.push(chars.next().filter(|c| *c != '\n')?),
            (None, c) if c.is_whitespace() || "|&;<>()*?[]{}#!".contains(c) => return None,
            (None, c) => path.push(c),
        }
    }
    let plain = quote.is_none()
        && !path.is_empty()
        && !path.chars().any(char::is_control)
        && !path.starts_with('-')
        && !rest.starts_with('~');
    plain.then_some(path)
}

/// 取代原指令送出的內容。輸出 `B;id`、base64、`E;id`；不適合著色時輸出 `N;id` 再執行原本的 `cat`。
pub fn remote_command(path: &str, id: u32, shell: ShellKind) -> Option<String> {
    let quote = |s: &str| format!("'{}'", s.replace('\'', r"'\''"));
    let file = quote(path);
    // 讓上鍵叫出的是使用者輸入的指令，而不是這段包裝。
    let history = match shell {
        ShellKind::Bash => format!("history -s {}; ", quote(&format!("cat {file}"))),
        ShellKind::Zsh => format!("print -rs -- {}; ", quote(&format!("cat {file}"))),
        ShellKind::Posix => String::new(),
        ShellKind::Other => return None,
    };
    Some(format!(
        " : __tm_cat; {history}if [ -f {file} ] && [ -r {file} ] && \
         [ \"$(wc -c < {file})\" -le {MAX_BYTES} ] && command -v base64 >/dev/null 2>&1; then \
         printf '\\033]7000;B;{id}\\007'; base64 < {file}; printf '\\033]7000;E;{id}\\007'; \
         else printf '\\033]7000;N;{id}\\007'; cat {file}; fi"
    ))
}

/// 解開遠端送來的 base64，忽略換行。
pub fn decode(body: &[u8]) -> Option<Vec<u8>> {
    let compact: Vec<u8> = body.iter().copied().filter(|b| !b.is_ascii_whitespace()).collect();
    STANDARD.decode(compact).ok()
}

static SYNTAXES: LazyLock<SyntaxSet> = LazyLock::new(two_face::syntax::extra_newlines);

/// 產生要顯示在終端機的內容。不是 UTF-8 或含有控制碼的檔案照原樣輸出。
pub fn render(path: &str, content: &[u8], theme: ThemeName) -> Vec<u8> {
    let raw = || {
        let mut out = Vec::with_capacity(content.len() + content.len() / 32);
        for &b in content {
            if b == b'\n' && out.last() != Some(&b'\r') {
                out.push(b'\r');
            }
            out.push(b);
        }
        out
    };
    let Ok(text) = std::str::from_utf8(content) else { return raw() };
    if text.contains('\x1b') {
        return raw();
    }

    let name = path.rsplit('/').next().unwrap_or(path);
    let extension = name.rsplit('.').next().unwrap_or(name);
    let syntax = SYNTAXES
        .find_syntax_by_extension(name)
        .or_else(|| SYNTAXES.find_syntax_by_extension(extension))
        .or_else(|| SYNTAXES.find_syntax_by_first_line(text.lines().next().unwrap_or("")));
    let Some(syntax) = syntax.filter(|s| s.name != "Plain Text") else { return raw() };

    let themes = two_face::theme::extra();
    let theme = themes.get(match theme {
        ThemeName::DarkPlus => EmbeddedThemeName::OneHalfDark,
        ThemeName::LightPlus => EmbeddedThemeName::OneHalfLight,
        ThemeName::SolarizedDark => EmbeddedThemeName::SolarizedDark,
    });
    let default = theme.settings.foreground;
    let mut highlighter = HighlightLines::new(syntax, theme);
    let deadline = Instant::now() + HIGHLIGHT_BUDGET;

    let mut out = String::with_capacity(text.len() * 2);
    for line in text.split_inclusive('\n') {
        let body = line.trim_end_matches(['\n', '\r']);
        let spans = (Instant::now() < deadline)
            .then(|| highlighter.highlight_line(line, &SYNTAXES).ok())
            .flatten();
        match spans {
            Some(spans) => {
                for (style, span) in spans {
                    let span = span.trim_end_matches(['\n', '\r']);
                    if span.is_empty() {
                        continue;
                    }
                    let c = style.foreground;
                    let mut sgr = String::new();
                    if Some(c) != default {
                        sgr = format!("38;2;{};{};{}", c.r, c.g, c.b);
                    }
                    for (flag, code) in [
                        (FontStyle::BOLD, "1"),
                        (FontStyle::ITALIC, "3"),
                        (FontStyle::UNDERLINE, "4"),
                    ] {
                        if style.font_style.contains(flag) {
                            if !sgr.is_empty() {
                                sgr.push(';');
                            }
                            sgr.push_str(code);
                        }
                    }
                    if sgr.is_empty() {
                        out.push_str(span);
                    } else {
                        out.push_str(&format!("\x1b[{sgr}m{span}\x1b[0m"));
                    }
                }
            },
            None => out.push_str(body),
        }
        if line.ends_with('\n') {
            out.push_str("\r\n");
        }
    }
    out.into_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_plain_cat_is_intercepted() {
        for (cmd, path) in [
            ("cat a.rs", "a.rs"),
            ("  cat /etc/hosts ", "/etc/hosts"),
            ("cat 'my file.txt'", "my file.txt"),
            (r"cat my\ file.txt", "my file.txt"),
            (r#"cat "a'b""#, "a'b"),
            ("cat 中文.md", "中文.md"),
        ] {
            assert_eq!(parse(cmd).as_deref(), Some(path), "{cmd}");
        }
        for cmd in [
            "cat", "cat ", "sudo cat a", "cat a b", "cat a | less", "cat *.rs", "cat ~/a",
            "cat -n a", "cat $F", "cat \"$F\"", "cat `x`", "cat a > b", "cat a;ls", "cat <a",
            "category a", "cat 'a", "cat a?", "cat {a,b}", "cat a &",
        ] {
            assert_eq!(parse(cmd), None, "{cmd}");
        }
    }

    #[test]
    fn remote_command_quotes_the_path() {
        let cmd = remote_command("a'; rm -rf x", 7, ShellKind::Posix).unwrap();
        assert!(cmd.contains(r"[ -f 'a'\''; rm -rf x' ]"));
        assert!(!cmd.contains('\n') && cmd.contains("7000;B;7"));
        assert!(remote_command("a", 1, ShellKind::Other).is_none());
    }

    #[cfg(unix)]
    #[test]
    fn remote_command_works_in_a_real_shell() {
        let dir = crate::store::tests::TempDir::new();
        let file = dir.0.join("it's a file.txt");
        std::fs::write(&file, "héllo\n".repeat(50)).unwrap();
        let run = |path: &str| {
            let cmd = remote_command(path, 3, ShellKind::Posix).unwrap();
            std::process::Command::new("sh").arg("-c").arg(cmd).output().unwrap()
        };
        let out = String::from_utf8(run(file.to_str().unwrap()).stdout).unwrap();
        let body = out.strip_prefix("\x1b]7000;B;3\x07").unwrap();
        let body = body.strip_suffix("\x1b]7000;E;3\x07").unwrap();
        assert_eq!(decode(body.as_bytes()).unwrap(), std::fs::read(&file).unwrap());

        let missing = run("/no/such/file");
        assert_eq!(missing.stdout, b"\x1b]7000;N;3\x07");
        assert!(!missing.status.success());
    }

    fn strip_sgr(bytes: &[u8]) -> String {
        let text = String::from_utf8(bytes.to_vec()).unwrap();
        let mut parts = text.split("\x1b[");
        let first = parts.next().unwrap().to_owned();
        parts.fold(first, |acc, p| acc + p.split_once('m').unwrap().1)
    }

    #[test]
    fn known_files_are_coloured_without_changing_the_text() {
        let code = "// 註解\nfn main() {\n    let x = \"字串\";\n}";
        for theme in ThemeName::ALL {
            let out = render("src/main.rs", code.as_bytes(), theme);
            assert!(out.contains(&0x1b));
            assert_eq!(strip_sgr(&out), code.replace('\n', "\r\n"));
        }
        assert!(render("run", b"#!/bin/bash\necho hi\n", ThemeName::DarkPlus).contains(&0x1b));
    }

    #[test]
    fn unknown_and_binary_files_pass_through() {
        assert_eq!(render("x", b"plain\n", ThemeName::DarkPlus), b"plain\r\n");
        assert_eq!(render("a.rs", b"\xff\xfe\n", ThemeName::DarkPlus), b"\xff\xfe\r\n");
        assert_eq!(render("a.rs", b"\x1b[31mx", ThemeName::DarkPlus), b"\x1b[31mx");
    }

    #[test]
    fn decode_ignores_line_breaks() {
        assert_eq!(decode(b"aGVs\r\nbG8=\r\n").unwrap(), b"hello");
        assert!(decode(b"!!!").is_none());
    }
}
