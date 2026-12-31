//! 連線後送出的隱藏設定指令，讓 bash 與 zsh 回報 OSC 133 標記。
//!
//! 不寫入任何檔案。bash 會把這一行從歷史中刪除；zsh 依賴行首空白與 `zshaddhistory`。

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShellKind {
    Bash,
    Zsh,
    /// sh、dash 等 POSIX shell：沒有 integration，但能執行 `cat` 著色指令。
    Posix,
    Other,
}

impl ShellKind {
    /// 由 `$SHELL` 的內容判斷。
    pub fn detect(path: &str) -> Self {
        match path.trim().rsplit(['/', '\\']).next().unwrap_or("") {
            "bash" => Self::Bash,
            "zsh" => Self::Zsh,
            "sh" | "dash" | "ash" | "ksh" | "mksh" | "busybox" => Self::Posix,
            _ => Self::Other,
        }
    }

    /// 要輸入到 shell 的設定指令（不含換行）。
    pub fn script(self) -> Option<&'static str> {
        match self {
            Self::Bash => Some(BASH),
            Self::Zsh => Some(ZSH),
            _ => None,
        }
    }
}

const BASH: &str = concat!(
    r#" __tm_p(){ local s=$?; printf '\033]133;D;%s\007\033]133;A\007' "$s"; return $s; };"#,
    r#" __tm_e(){ case "$PS1" in *'133;B'*) ;; *) PS1="$PS1"'\[\033]133;B\007\]';; esac; };"#,
    r#" __tm_h(){ local h="$(history 1)"; case "$h" in *__tm_h*) h="${h#"${h%%[0-9]*}"}"; history -d "${h%%[^0-9]*}";; esac; };"#,
    r#" __tm_h; unset -f __tm_h;"#,
    r#" case "$(declare -p PROMPT_COMMAND 2>/dev/null)" in "declare -a"*) PROMPT_COMMAND=(__tm_p "${PROMPT_COMMAND[@]}" __tm_e);;"#,
    r#" *) PROMPT_COMMAND="__tm_p"$'\n'"$PROMPT_COMMAND"$'\n'"__tm_e";; esac;"#,
    r#" printf '\033]7000;ready\007'"#,
);

const ZSH: &str = concat!(
    r#" __tm_p(){ printf '\033]133;D;%s\007\033]133;A\007' "$?"; };"#,
    r#" __tm_e(){ [[ "$PROMPT" == *'133;B'* ]] || PROMPT="$PROMPT"$'%{\033]133;B\007%}'; };"#,
    r#" __tm_a(){ [[ "$1" != *__tm_* ]]; };"#,
    r#" precmd_functions=(__tm_p $precmd_functions __tm_e);"#,
    r#" zshaddhistory_functions+=(__tm_a);"#,
    r#" printf '\033]7000;ready\007'"#,
);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_shells() {
        assert_eq!(ShellKind::detect("/bin/bash\n"), ShellKind::Bash);
        assert_eq!(ShellKind::detect("/usr/local/bin/zsh"), ShellKind::Zsh);
        assert_eq!(ShellKind::detect("/bin/dash"), ShellKind::Posix);
        assert_eq!(ShellKind::detect("/usr/bin/fish"), ShellKind::Other);
        assert_eq!(ShellKind::detect(""), ShellKind::Other);
    }

    #[test]
    fn scripts_are_single_lines_without_history_expansion() {
        for kind in [ShellKind::Bash, ShellKind::Zsh] {
            let script = kind.script().unwrap();
            assert!(script.starts_with(' ') && !script.contains(['\n', '\t', '\x1b']));
            // 互動模式下 `!` 後接文字會觸發歷史展開。
            assert!(!script.replace("!= ", "").contains('!'), "{script}");
        }
        assert!(ShellKind::Other.script().is_none());
    }
}
