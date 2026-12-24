# FluxDL 編碼規範

> 架構總覽見 [ARCHITECTURE.md](ARCHITECTURE.md)；任務進度見 [TASKS.md](TASKS.md)；驗收清單見 [ACCEPTANCE.md](ACCEPTANCE.md)。

## 1. 工具鏈與驗證閘門
- **Rust**：Stable MSVC 工具鏈，**Edition 2024**。若新開 shell 找不到 `cargo`，先執行 `$env:Path += ";$env:USERPROFILE\.cargo\bin"`。
- **專案靜態硬化**：已在 `Cargo.toml` `[lints]` 與 `clippy.toml` 強制啟用：
  - `unsafe_code = "deny"`（僅 Windows FFI 封裝處需以 `#[expect(unsafe_code, reason = "...")]` 嚴格說明安全契約）
  - `clippy::pedantic = "warn"`
  - `unwrap_used` / `expect_used` / `panic` / `todo` / `unimplemented` / `let_underscore_must_use = "deny"`（測試代碼由 `clippy.toml` 放行）
  - `cognitive_complexity <= 15`、`too_many_lines <= 60`
- **提交前強制驗證**：
  1. `cargo fmt --all -- --check`
  2. `cargo clippy --all-targets -- -D warnings`
  3. `cargo test`

## 2. 硬性工程原則
1. **輕量依賴紀律**：不隨意新增依賴。`tokio` 僅啟用 `rt`、`time`、`sync`、`net`、`io-util`、`macros`（`dev-dependencies` 另啟用 `test-util`）；禁止 `full`、`rt-multi-thread`、`reqwest`、`hyper`、`anyhow`、`log`。
2. **核心與 UI 解耦**：`src/lib.rs` 匯出 `config_sync`、`rpc_client`、`process_manager`、`app`、`platform`、`view`、`logging`，**不得依賴 `slint`**；`src/main.rs`、`src/bridge/` 與 `src/bridge_sync.rs` 僅屬於二進位目標。
3. **檔案規模與控制流**：單一原始檔軟上限 800 行、單一函式 60 行內、控制流嵌套不超過 3 層（善用 Guard Clauses 與 `let ... else`）。
4. **零 panic 與明確錯誤處理**：生產代碼禁止 `.unwrap()` / `.expect()` / `panic!()` 與非受控 UTF-8 位元組切片；錯誤型別手寫 `Display` 與 `std::error::Error`。
5. **i18n 與台灣繁中術語規範**：
   - Rust 端原則上只傳遞列舉與資料參數，面向使用者的介面字串由 Slint `@tr(...)` 組裝並收錄於 `ui/translations/zh_TW/LC_MESSAGES/fluxdl.po`。
   - 台灣繁體中文統一使用「**設定**」（不用「設置」）、「**全域**」（不用「全局」），且須通過 `tests/i18n_coverage.rs` 100% 覆蓋、無孤兒 `msgid` 與 `{0}`/`{1}` 佔位符一致驗證。
6. **Slint 佈局與無障礙準則**：
   - 固定高度橫向列內含固定高度子元件時，必須以 `VerticalLayout { alignment: center; }` 或對稱上下內距置中，避免貼邊與裁切。
   - 互動元件須具備 `FocusScope` 鍵盤支援與 `accessible-role` / `accessible-label`；純圖示按鈕應提供 `tooltip` 或 `accessible-label`。
7. **測試隔離**：單元與整合測試一律使用 `tempfile`，不得讀寫 `%APPDATA%\FluxDL` 或專案外檔案，並確保啟動的任何 `aria2c` 子進程於測試結束前完全退出。
