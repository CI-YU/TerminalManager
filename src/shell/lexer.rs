//! 指令列的詞法分類，決定每個字元的顏色。

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Class {
    Command,
    Subcommand,
    Flag,
    Variable,
    Path,
    String,
    Comment,
    Keyword,
    Operator,
}

impl Class {
    pub const ALL: [Self; 9] = [
        Self::Command,
        Self::Subcommand,
        Self::Flag,
        Self::Variable,
        Self::Path,
        Self::String,
        Self::Comment,
        Self::Keyword,
        Self::Operator,
    ];
}

const KEYWORDS: &[&str] = &[
    "if", "then", "else", "elif", "fi", "for", "while", "until", "do", "done", "case", "esac",
    "in", "function", "select", "time", "{", "}", "!", "[[", "]]",
];
/// 這些關鍵字之後不是指令位置。
const NO_COMMAND_AFTER: &[&str] = &["for", "case", "in", "function", "select", "[[", "]]", "}"];
/// 會再執行另一個指令的指令。
const WRAPPERS: &[&str] = &[
    "sudo", "doas", "env", "nohup", "nice", "ionice", "time", "exec", "command", "builtin",
    "xargs", "watch", "strace", "stdbuf", "setsid", "timeout",
];
const WITH_SUBCOMMAND: &[&str] = &[
    "git", "docker", "podman", "docker-compose", "kubectl", "helm", "systemctl", "service", "apt",
    "apt-get", "apt-cache", "yum", "dnf", "pacman", "zypper", "brew", "snap", "flatpak", "npm",
    "pnpm", "yarn", "npx", "cargo", "rustup", "go", "pip", "pip3", "poetry", "uv", "conda",
    "terraform", "ansible", "aws", "gcloud", "az", "gh", "ip", "nmcli", "timedatectl",
    "hostnamectl", "loginctl", "journalctl", "tmux", "svn", "hg", "flutter", "dart", "dotnet",
    "openssl", "ufw", "firewall-cmd", "certbot", "supervisorctl", "pm2", "make", "zfs", "zpool",
    "lxc", "virsh", "vagrant", "composer", "php", "bundle", "rails", "gem",
];

#[derive(Clone, Copy, PartialEq)]
enum Expect {
    Command,
    Subcommand,
    Argument,
}

/// 逐字元分類；`None` 表示維持預設顏色。
pub fn classify(text: &[char]) -> Vec<Option<Class>> {
    let mut out = vec![None; text.len()];
    let mut expect = Expect::Command;
    let mut wrapped = false;
    let mut i = 0;

    while i < text.len() {
        let c = text[i];
        if c == '\\' && text.get(i + 1) == Some(&'\n') {
            i += 2;
            continue;
        }
        if c == '\n' {
            expect = Expect::Command;
            i += 1;
            continue;
        }
        if c.is_whitespace() {
            i += 1;
            continue;
        }
        if c == '#' {
            let end = text[i..].iter().position(|&c| c == '\n').map_or(text.len(), |n| i + n);
            out[i..end].fill(Some(Class::Comment));
            i = end;
            continue;
        }
        if "|&;()<>".contains(c) {
            let redirect = c == '<' || c == '>' || (c == '&' && text.get(i + 1) == Some(&'>'));
            out[i] = Some(Class::Operator);
            i += 1;
            if !redirect {
                expect = Expect::Command;
                wrapped = false;
            } else {
                // `>>`、`2>&1`、`<(` 等。
                while i < text.len() && "<>&".contains(text[i]) {
                    out[i] = Some(Class::Operator);
                    i += 1;
                }
                // 重新導向的對象不是指令。
                let start = skip_space(text, i);
                if start < text.len() && !"|;()\n".contains(text[start]) {
                    let end = word_end(text, start);
                    paint_word(text, start, end, Some(Class::Path), &mut out);
                    i = end;
                }
            }
            continue;
        }

        let end = word_end(text, i);
        let word: String = text[i..end].iter().collect();
        let base = match expect {
            _ if text.get(end).is_some_and(|c| *c == '<' || *c == '>')
                && word.chars().all(|c| c.is_ascii_digit()) =>
            {
                Some(Class::Operator)
            },
            Expect::Command if is_assignment(&word) => {
                let eq = i + word.chars().position(|c| c == '=').unwrap_or(0);
                out[i..eq].fill(Some(Class::Variable));
                paint_word(text, eq + 1, end, None, &mut out);
                i = end;
                continue;
            },
            Expect::Command if !wrapped && KEYWORDS.contains(&word.as_str()) => {
                if NO_COMMAND_AFTER.contains(&word.as_str()) {
                    expect = Expect::Argument;
                }
                Some(Class::Keyword)
            },
            Expect::Command if wrapped && word.starts_with('-') => Some(Class::Flag),
            // `timeout 5 cmd`、`nice 10 cmd`。
            Expect::Command
                if wrapped && word.starts_with(|c: char| c.is_ascii_digit()) =>
            {
                None
            },
            Expect::Command => {
                let name = word.rsplit('/').next().unwrap_or(&word);
                if WRAPPERS.contains(&name) {
                    wrapped = true;
                } else {
                    expect = if WITH_SUBCOMMAND.contains(&name) {
                        Expect::Subcommand
                    } else {
                        Expect::Argument
                    };
                }
                Some(Class::Command)
            },
            _ if word.starts_with('-') && word.len() > 1 => Some(Class::Flag),
            Expect::Subcommand if is_plain(&word) => {
                expect = Expect::Argument;
                Some(Class::Subcommand)
            },
            _ if expect == Expect::Argument && word == "in" && follows_for(text, i) => {
                Some(Class::Keyword)
            },
            _ if is_path(&word) => Some(Class::Path),
            _ => None,
        };
        paint_word(text, i, end, base, &mut out);
        i = end;
    }
    out
}

fn skip_space(text: &[char], mut i: usize) -> usize {
    while text.get(i).is_some_and(|c| *c == ' ' || *c == '\t') {
        i += 1;
    }
    i
}

/// 一個詞的結尾，考慮引號、跳脫字元與 `$(...)`。
fn word_end(text: &[char], start: usize) -> usize {
    let mut i = start;
    while i < text.len() {
        match text[i] {
            '\\' if text.get(i + 1) == Some(&'\n') => return i,
            '\\' => i += 2,
            q @ ('\'' | '"' | '`') => i = quote_end(text, i, q),
            '$' if text.get(i + 1) == Some(&'(') => {
                let mut depth = 0;
                i += 1;
                while i < text.len() {
                    depth += match text[i] {
                        '(' => 1,
                        ')' => -1,
                        _ => 0,
                    };
                    i += 1;
                    if depth == 0 {
                        break;
                    }
                }
            },
            c if c.is_whitespace() || "|&;()<>".contains(c) => return i,
            _ => i += 1,
        }
    }
    i.min(text.len())
}

fn quote_end(text: &[char], start: usize, quote: char) -> usize {
    let mut i = start + 1;
    while i < text.len() {
        if text[i] == '\\' && quote != '\'' {
            i += 2;
            continue;
        }
        if text[i] == quote {
            return i + 1;
        }
        i += 1;
    }
    text.len()
}

/// 為詞上色，並另外標出其中的字串與變數。
fn paint_word(
    text: &[char],
    start: usize,
    end: usize,
    base: Option<Class>,
    out: &mut [Option<Class>],
) {
    let mut i = start;
    let mut class = base;
    let mut string_end = start;
    while i < end {
        if i >= string_end {
            class = base;
            if text[i] == '\'' || text[i] == '"' {
                string_end = quote_end(text, i, text[i]).min(end);
                class = Some(Class::String);
                if text[i] == '\'' {
                    out[i..string_end].fill(class);
                    i = string_end;
                    continue;
                }
            }
        }
        if text[i] == '\\' {
            out[i..(i + 2).min(end)].fill(class);
            i += 2;
        } else if text[i] == '$' {
            let stop = variable_end(text, i, end);
            out[i..stop].fill(if stop > i + 1 { Some(Class::Variable) } else { class });
            i = stop;
        } else {
            out[i] = class;
            i += 1;
        }
    }
}

fn variable_end(text: &[char], start: usize, end: usize) -> usize {
    let mut i = start + 1;
    match text.get(i) {
        Some('{') => {
            while i < end && text[i] != '}' {
                i += 1;
            }
            (i + 1).min(end)
        },
        Some(c) if "?!#$@*-".contains(*c) || c.is_ascii_digit() => (i + 1).min(end),
        _ => {
            while i < end && (text[i].is_ascii_alphanumeric() || text[i] == '_') {
                i += 1;
            }
            i
        },
    }
}

fn is_assignment(word: &str) -> bool {
    word.split_once('=').is_some_and(|(name, _)| {
        !name.is_empty()
            && !name.starts_with(|c: char| c.is_ascii_digit())
            && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    })
}

fn is_plain(word: &str) -> bool {
    word.chars().all(|c| c.is_ascii_alphanumeric() || "-_:.".contains(c))
}

fn is_path(word: &str) -> bool {
    word.contains('/') || word == "~" || word == "." || word == ".."
}

fn follows_for(text: &[char], at: usize) -> bool {
    let before: String = text[..at].iter().collect();
    let words: Vec<_> = before.split_whitespace().rev().take(2).collect();
    words.len() == 2 && (words[1] == "for" || words[1] == "case" || words[1] == "select")
}

#[cfg(test)]
mod tests {
    use super::{Class::*, *};

    /// 取出某段文字的分類；整段必須一致。
    fn class(line: &str, part: &str) -> Option<Class> {
        let text: Vec<char> = line.chars().collect();
        let start = line[..line.find(part).unwrap()].chars().count();
        let got = &classify(&text)[start..start + part.chars().count()];
        assert!(got.iter().all(|c| *c == got[0]), "{line:?} {part:?}: {got:?}");
        got[0]
    }

    #[test]
    fn position_decides_what_is_a_command() {
        assert_eq!(class("git log", "git"), Some(Command));
        assert_eq!(class("git log", "log"), Some(Subcommand));
        assert_eq!(class("echo git", "git"), None);
        assert_eq!(class("ls | grep x", "grep"), Some(Command));
        assert_eq!(class("a && b; c", "c"), Some(Command));
    }

    #[test]
    fn wrappers_and_assignments() {
        assert_eq!(class("sudo -u root git pull", "-u"), Some(Flag));
        assert_eq!(class("sudo apt install x", "apt"), Some(Command));
        assert_eq!(class("sudo apt install x", "install"), Some(Subcommand));
        assert_eq!(class("FOO=1 make", "FOO"), Some(Variable));
        assert_eq!(class("FOO=1 make", "make"), Some(Command));
        assert_eq!(class("timeout 5 curl x", "curl"), Some(Command));
    }

    #[test]
    fn flags_paths_strings_and_comments() {
        assert_eq!(class("ls -la /etc", "-la"), Some(Flag));
        assert_eq!(class("ls -la /etc", "/etc"), Some(Path));
        assert_eq!(class("echo 'a b' # 註解", "'a b'"), Some(String));
        assert_eq!(class("echo 'a b' # 註解", "# 註解"), Some(Comment));
        assert_eq!(class("echo a#b", "a#b"), None);
        assert_eq!(class("ls > out.txt", "out.txt"), Some(Path));
        assert_eq!(class("ls 2>&1", "2>&"), Some(Operator));
    }

    #[test]
    fn variables_inside_strings() {
        assert_eq!(class(r#"echo "hi $USER!""#, "$USER"), Some(Variable));
        assert_eq!(class(r#"echo "hi $USER!""#, "hi "), Some(String));
        assert_eq!(class("echo '$USER'", "$USER"), Some(String));
        assert_eq!(class("echo ${A:-b}/x", "${A:-b}"), Some(Variable));
    }

    #[test]
    fn keywords() {
        let line = "for f in *.txt; do cat $f; done";
        assert_eq!(class(line, "for"), Some(Keyword));
        assert_eq!(class(line, "in"), Some(Keyword));
        assert_eq!(class(line, "do"), Some(Keyword));
        assert_eq!(class(line, "cat"), Some(Command));
        assert_eq!(class("echo done", "done"), None);
    }

    #[test]
    fn continued_lines_keep_their_position() {
        assert_eq!(class("docker \\\nrun -it x", "run"), Some(Subcommand));
        assert_eq!(class("echo \\\ngit", "git"), None);
    }

    #[test]
    fn unfinished_input_never_panics() {
        let line = "a \"b $(c 'd ${e \\";
        for n in 0..=line.chars().count() {
            let text: Vec<char> = line.chars().take(n).collect();
            assert_eq!(classify(&text).len(), n);
        }
    }
}
