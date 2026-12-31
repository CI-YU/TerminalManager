//! 設定檔位置與安全寫檔。

use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result};

/// 設定資料夾：`TM_CONFIG_DIR`，否則 Windows 為 `%APPDATA%\TerminalManager-gpui\config`。
pub fn config_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("TM_CONFIG_DIR").filter(|d| !d.is_empty()) {
        return dir.into();
    }
    directories::ProjectDirs::from("", "", "TerminalManager-gpui")
        .map(|dirs| dirs.config_dir().to_path_buf())
        .unwrap_or_else(|| PathBuf::from("TerminalManager-gpui"))
}

/// 先寫暫存檔再取代，避免只寫到一半。
pub fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    let dir = path.parent().context("路徑沒有上層資料夾")?;
    fs::create_dir_all(dir).with_context(|| format!("無法建立資料夾 {}", dir.display()))?;
    let tmp = path.with_extension("json.tmp");
    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file =
        options.open(&tmp).with_context(|| format!("無法寫入 {}", tmp.display()))?;
    file.write_all(bytes)?;
    file.sync_all()?;
    drop(file);
    fs::rename(&tmp, path).with_context(|| format!("無法取代 {}", path.display()))?;
    Ok(())
}

pub fn unix_time() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// 程式異常結束時，把時間與原因附加到 `crash.log`。
pub fn install_crash_log() {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let dir = config_dir();
        let _ = fs::create_dir_all(&dir);
        if let Ok(mut file) =
            fs::OpenOptions::new().create(true).append(true).open(dir.join("crash.log"))
        {
            let _ = writeln!(file, "[unix {}] {info}", unix_time());
        }
        previous(info);
    }));
}
