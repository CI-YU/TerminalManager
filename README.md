# Terminal Manager

以 Rust 與 [gpui](https://www.gpui.rs/) 製作的終端機管理程式：把 SSH 主機與本機 shell 整理在側欄，點一下就連線。功能規格見 [prd.md](prd.md)。

目標平台是 Windows 11；macOS 可以建置與執行，供開發使用。

## 建置

需要最新的 stable Rust（以 1.101 開發）。

- **Windows**：Visual Studio Build Tools（「使用 C++ 的桌面開發」工作負載）。
- **macOS**：Xcode。

```sh
cargo run              # 開發版
cargo build --release  # 正式版，輸出在 target/release/
```

macOS 的 `.app` 由 `scripts/bundle-macos.sh` 產生，輸出在 `target/release/`。

## 發佈

每次推送到 `main`，GitHub Actions 都會在 Windows 與 macOS 測試並打包，檔案附在該次執行的頁面。發佈新版本：

1. 修改 `Cargo.toml` 的 `version` 並推送到 `main`，等打包成功。
2. 推送同號的標籤（例如 `v1.0.1`），打包後會自動發佈到 Releases。

執行檔沒有付費憑證的簽章，第一次開啟時系統會警告：Windows 按「其他資訊」→「仍要執行」；macOS 先開啟一次，再到「系統設定」→「隱私權與安全性」按「強制打開」。

## 測試

```sh
cargo test
cargo clippy --all-targets
```

`tests/ssh.rs` 內附測試用的 SSH 伺服器，不需要真實主機；測試會執行本機的 bash 與 zsh，但使用獨立的暫存家目錄。

### 檢查畫面

`driver` feature 可以從標準輸入操作視窗並截圖，只供開發使用，正式版不要開啟：

```sh
printf 'wait 1000\nscreenshot /tmp/main.png\nquit\n' \
  | TM_CONFIG_DIR=/tmp/tm-test GPUI_KIT_DRIVER=stdin cargo run --features driver
```

需要可以連線的主機時，執行測試伺服器（帳號 `me`、密碼 `secret`，30 秒後結束）：

```sh
cargo test --test ssh -- --ignored --nocapture serve_for_manual_check
```

## macOS 快速鍵

[prd.md](prd.md) 的快速鍵在 macOS 也能用，另外可以改按 `Cmd`：`Cmd+T` 新增分頁、`Cmd+W` 關閉分頁、`Cmd+F` 搜尋、`Cmd+C`／`Cmd+V` 複製與貼上、`Cmd` 加 `+`／`-`／`0` 縮放文字、`Cmd+,` 設定、`Cmd+Q` 結束。

## 資料位置

| 平台 | 資料夾 |
|---|---|
| Windows | `%APPDATA%\TerminalManager-gpui\config` |
| macOS | `~/Library/Application Support/TerminalManager-gpui` |

`sessions.json` 存放主機、認證與已知指紋，密碼以主密碼加密；`settings.json` 存放介面設定；當機紀錄在 `crash.log`。

| 環境變數 | 用途 |
|---|---|
| `TM_CONFIG_DIR` | 改用其他資料夾，測試時不影響真實資料 |
| `TM_STATS` | 每半秒輸出解析量、畫面數與最長畫面間隔 |
| `TM_IME_LOG` | 輸出輸入法事件與游標位置 |

## 程式結構

| 檔案 | 內容 |
|---|---|
| `app.rs`、`dialogs.rs`、`view.rs`、`tree.rs` | 視窗與分頁、對話框、終端機畫面、側欄清單 |
| `engine.rs`、`backend.rs` | 終端機狀態與解析、後端介面 |
| `ssh.rs`、`local.rs`、`reconnect.rs` | SSH 連線（跳板、轉發）、本機 shell、重連規則 |
| `shell/` | shell integration、輸入列上色、失敗標記 |
| `cat.rs` | `cat` 著色 |
| `icons.rs` | 內嵌的圖示字型、Powerline 分隔符號 |
| `store.rs`、`crypto.rs`、`model.rs`、`settings.rs` | 資料檔、加密、資料結構、設定 |
| `vendor/alacritty_terminal/` | 修改過的終端核心，差異見 [CHANGES.md](vendor/alacritty_terminal/CHANGES.md) |

## 內嵌字型

`assets/fonts/SymbolsNerdFontMono-Regular.ttf` 是 [Nerd Fonts](https://github.com/ryanoasis/nerd-fonts) 3.5.1 的 Symbols Nerd Font Mono，以 MIT 授權，授權全文在 [LICENSE-SymbolsNerdFont.txt](assets/fonts/LICENSE-SymbolsNerdFont.txt)。終端機字型本身就是 Nerd Font 時，使用它自己的圖示。
