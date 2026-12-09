# FluxDL 編碼規範（給實作代理）

> 指揮：Claude Opus 5.5（規劃、審查）｜實作：Gemini 4 Neon（`pro` 子代理）
> 架構總覽見 [ARCHITECTURE.md](ARCHITECTURE.md)；階段任務見 [TASKS.md](TASKS.md)。

## 1. 工具鏈與指令
- Rust **1.100.1** stable MSVC，**Edition 2024**。cargo 位於 `%USERPROFILE%\.cargo\bin`；在新開的 shell 中若找不到，需先執行 `$env:Path += ";$env:USERPROFILE\.cargo\bin"`。
- 依賴一律用 `cargo add <crate> [--no-default-features] [-F ...]` 加入，以取得**最新穩定版**。不憑記憶寫版本號；API 不確定時查 docs.rs（例如 `getrandom` 0.3 起改為 `getrandom::fill`；`notify` 各版本的 API 也有差異）。
- 每完成一個模組都執行：`cargo test`、`cargo clippy --all-targets -- -D warnings`、`cargo fmt --check`。

## 2. 硬性原則
1. **輕量**：不加入規格以外的依賴。tokio 只允許 `rt`、`time`、`sync`、`net`、`io-util`、`macros`；dev-dependency 可另加 `test-util`。禁用 `full`、`rt-multi-thread`、reqwest、hyper、anyhow、log。
2. **crate 結構**：`src/lib.rs` 匯出 `config_sync`、`rpc_client`、`process_manager`（以及後續的 `app`、`ui` 純邏輯部分）；`src/main.rs` 是 bin。核心模組**不得依賴 slint**。
3. **不得 panic**：生產代碼禁用 `unwrap()` / `expect()`（測試中可用）。錯誤使用自定義 enum，手寫 `Display` 並實作 `std::error::Error`，不引入 thiserror。
4. **Rust 端不產生面向使用者的字串**：只回傳列舉與參數，文字由 Slint `@tr()` 組裝（i18n 需要）。
5. **註釋**：使用簡潔英文，只解釋「為什麼」。公開 API 寫 `///` 文件。
6. **Windows 優先，保持可移植**：Windows 專屬代碼用 `#[cfg(windows)]` 隔離，非 Windows 平台需能編譯（可以是簡化實作）。
7. **跑測試不污染環境**：測試一律使用 `tempfile` 臨時目錄，絕不讀寫 `%APPDATA%\FluxDL` 或專案外檔案。整合測試如需啟動 aria2c，必須保證測試結束時進程已退出。

## 3. 完成回報格式
回報時請列出：完成的檔案清單、`cargo test` 摘要（通過/失敗數）、clippy 結果、偏離規格之處及理由、待決問題。
