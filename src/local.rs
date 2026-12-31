//! 本機終端機：Windows 使用 ConPTY，macOS 使用系統 PTY。

use std::{
    io::{Read, Write},
    path::PathBuf,
    sync::{Arc, Mutex, mpsc},
    thread,
    time::Duration,
};

use anyhow::{Context, Result};
use portable_pty::{ChildKiller, CommandBuilder, MasterPty, PtySize, native_pty_system};

use crate::backend::*;

pub struct LocalBackend {
    output: Option<Output>,
    input: mpsc::Sender<Vec<u8>>,
    master: Arc<Mutex<Option<Box<dyn MasterPty + Send>>>>,
    killer: Box<dyn ChildKiller + Send + Sync>,
}

/// 預設 shell：PowerShell 7（Program Files、PATH），再來是 Windows PowerShell 5.1。
#[cfg(windows)]
pub fn default_shell() -> PathBuf {
    let installed = std::env::var_os("ProgramFiles")
        .map(|dir| PathBuf::from(dir).join(r"PowerShell\7\pwsh.exe"))
        .filter(|path| path.is_file());
    let on_path = || {
        std::env::split_paths(&std::env::var_os("PATH")?)
            .map(|dir| dir.join("pwsh.exe"))
            .find(|path| path.is_file())
    };
    installed.or_else(on_path).unwrap_or_else(|| {
        let root = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
        PathBuf::from(root).join(r"System32\WindowsPowerShell\v1.0\powershell.exe")
    })
}

#[cfg(not(windows))]
pub fn default_shell() -> PathBuf {
    std::env::var_os("SHELL").filter(|s| !s.is_empty()).unwrap_or_else(|| "/bin/sh".into()).into()
}

fn pty_size(size: Size) -> PtySize {
    PtySize { rows: size.rows, cols: size.cols, pixel_width: 0, pixel_height: 0 }
}

impl LocalBackend {
    pub fn spawn(shell: Option<&str>, size: Size) -> Result<Self> {
        let program = shell
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(default_shell);
        let pair = native_pty_system().openpty(pty_size(size)).context("無法建立終端機")?;

        let mut command = CommandBuilder::new(&program);
        // 從 Finder 啟動時 PATH 只有系統資料夾，登入 shell 才會讀到使用者的設定。
        #[cfg(target_os = "macos")]
        if program.file_name().is_some_and(|name| ["zsh", "bash", "fish"].iter().any(|s| name == *s)) {
            command.arg("-l");
        }
        command.env("TERM", "xterm-256color");
        command.env("COLORTERM", "truecolor");
        // 從 Finder 啟動時沒有語系，中文會顯示成問號。
        #[cfg(target_os = "macos")]
        if std::env::var_os("LANG").is_none() {
            command.env("LANG", "zh_TW.UTF-8");
        }
        if let Some(dirs) = directories::UserDirs::new() {
            command.cwd(dirs.home_dir());
        }
        let mut child = pair
            .slave
            .spawn_command(command)
            .with_context(|| format!("無法啟動 {}", program.display()))?;
        drop(pair.slave);

        let killer = child.clone_killer();
        let mut reader = pair.master.try_clone_reader()?;
        let mut writer = pair.master.take_writer()?;
        let master = Arc::new(Mutex::new(Some(pair.master)));
        let (producer, output) = output_pair();
        let _ = producer.events.send(BackendEvent::Connected);

        let (input, input_rx) = mpsc::channel::<Vec<u8>>();
        thread::Builder::new().name("pty-write".into()).spawn(move || {
            for data in input_rx {
                if writer.write_all(&data).and_then(|_| writer.flush()).is_err() {
                    break;
                }
            }
        })?;

        let finished = producer.clone();
        let data = producer.data;
        thread::Builder::new().name("pty-read".into()).spawn(move || {
            let mut buffer = vec![0; 64 * 1024];
            while let Ok(n @ 1..) = reader.read(&mut buffer) {
                if data.send(buffer[..n].to_vec()).is_err() {
                    break;
                }
            }
        })?;

        let shared = master.clone();
        thread::Builder::new().name("pty-wait".into()).spawn(move || {
            let _ = child.wait();
            finished.finish(Exit::Clean);
            // ConPTY 要關閉後讀取端才會結束；先留一點時間讀完最後的輸出。
            thread::sleep(Duration::from_millis(100));
            shared.lock().unwrap().take();
        })?;

        Ok(Self { output: Some(output), input, master, killer })
    }
}

impl TerminalBackend for LocalBackend {
    fn take_output(&mut self) -> Option<Output> {
        self.output.take()
    }

    fn write(&self, data: &[u8]) {
        let _ = self.input.send(data.to_vec());
    }

    fn resize(&self, size: Size) {
        if let Some(master) = &*self.master.lock().unwrap() {
            let _ = master.resize(pty_size(size));
        }
    }
}

impl Drop for LocalBackend {
    fn drop(&mut self) {
        let _ = self.killer.kill();
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn runs_a_shell_and_reports_its_end() {
        let mut b = LocalBackend::spawn(Some("/bin/sh"), Size { cols: 80, rows: 24 }).unwrap();
        let out = b.take_output().unwrap();
        b.write(b"echo $((40+2)); exit\n");
        let mut text = Vec::new();
        while let Ok(data) = out.data.recv_timeout(Duration::from_secs(5)) {
            text.extend(data);
        }
        assert!(String::from_utf8_lossy(&text).contains("42"));
        assert_eq!(*out.exit.lock().unwrap(), Some(Exit::Clean));
    }

    #[test]
    fn missing_shell_is_an_error() {
        assert!(LocalBackend::spawn(Some("/no/such/shell"), Size { cols: 80, rows: 24 }).is_err());
    }
}
