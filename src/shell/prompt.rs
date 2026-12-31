//! 依外觀判斷提示字元與密碼提示。

/// 沒有 shell integration 時，游標前的文字看起來是否為 shell 提示字元。
pub fn looks_like_prompt(before_cursor: &str) -> bool {
    let text = before_cursor.trim_end_matches([' ', '\u{a0}']);
    // 提示字元後最多接一個空白；更多空白多半是程式自己的輸出。
    if before_cursor.chars().count() - text.chars().count() > 1 {
        return false;
    }
    match text.chars().last() {
        Some('❯' | '➜' | 'λ' | '»' | '\u{e0b0}') => true,
        Some('$' | '#' | '%') => true,
        // 單獨的 `>` 是 PS2 或 REPL，不算。
        Some('>') => text.chars().count() > 1 && !text.ends_with(">>"),
        _ => false,
    }
}

/// 是否為詢問密碼的提示，例如 `[sudo] password for me:`。
pub fn asks_password(before_cursor: &str) -> bool {
    let text = before_cursor.trim_end();
    if !(text.ends_with(':') || text.ends_with('：')) {
        return false;
    }
    let lower = text.to_lowercase();
    ["password", "passphrase", "密碼"].iter().any(|word| lower.contains(word))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognises_common_prompts() {
        for p in ["me@host:~$ ", "root@h:/# ", "[me@h ~]$ ", "h% ", "~/src ❯ ", "PS C:\\> ", "sh-5.1$ "] {
            assert!(looks_like_prompt(p), "{p:?}");
        }
        for p in ["", "> ", ">>> ", "Password: ", "total 12", "50%   ", "mysql> x"] {
            assert!(!looks_like_prompt(p), "{p:?}");
        }
    }

    #[test]
    fn recognises_password_prompts() {
        for p in [
            "[sudo] password for me: ",
            "Password:",
            "me@host's password: ",
            "Enter passphrase for key '/x': ",
            "[sudo] me 的密碼：",
            "密碼: ",
        ] {
            assert!(asks_password(p), "{p:?}");
        }
        for p in ["", "password", "echo password: x", "Name: ", "Changing password for me."] {
            assert!(!asks_password(p), "{p:?}");
        }
    }
}
