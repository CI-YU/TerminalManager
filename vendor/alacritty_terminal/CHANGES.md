# 與上游 alacritty_terminal 0.26.0 的差異

目的：捲動歷史的每一行不再保留尾端空白，減少記憶體用量。授權與上游相同（Apache-2.0）。

| 檔案 | 修改 |
|---|---|
| `src/grid/row.rs` | 新增 `Row::compact` 與 `Row::expand`。壓縮後的行只保留到最後一個不同的字元格，再加一格代表其後所有欄位；讀取超出長度的欄位時回傳該格。比較兩行時以邏輯內容為準 |
| `src/grid/storage.rs` | 預先配置的備用行只有一格寬，使用前才展開 |
| `src/grid/mod.rs` | 行捲入歷史時壓縮；重複使用的行在清除前先展開。新增 `Grid::scrolled`，記錄累計捲出的行數，用來長期指認某一行 |
| `src/term/cell.rs` | 新增 `Flags::COMMAND_FAILED`，標記失敗的指令所在行 |
| `src/grid/resize.rs` | 改變大小前先展開所有行，完成後重新壓縮歷史 |

不變條件：畫面上可見的行永遠是完整寬度；只有歷史中的行可能較短，寫入歷史行之前必須檢查 `Row::len()`。

上游的 `tests/ref`（46 MB 錄製檔）沒有收進本專案。更新版本時，請把上游的 `tests` 複製回來執行 `cargo test`。
