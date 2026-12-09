# FluxDL 驗收測試清單（Phase 4 交付）

> 最終產物：`D:\workplace\AI-project\Aria2-software\target\release\fluxdl.exe`
> 建置配置：`opt-level = "z"`, `lto = "fat"`, `codegen-units = 1`, `strip = true`, `panic = "abort"`
> 渲染器策略：FemtoVG (OpenGL) 為主 + Software 自動降級

---

## 1. 建置與體積實測報告

| 指標 | 實測結果 | 說明 |
|---|---|---|
| `opt-level = "z"` 單檔體積（採用） | **8.86 MB** (`9,285,632` bytes) | 比 `"s"` 小 838 KB（約 8.5%），已內含 FemtoVG + Software 雙渲染器、繁中/英文語系與全部 SVG 圖示，零外部 DLL |
| `opt-level = "s"` 單檔體積（對比） | **9.67 MB** (`10,143,232` bytes) | 較大，故維持 `opt-level = "z"` |
| 自動化測試（`cargo test`） | **53 / 53 通過** | 48 單元測試 + 2 真實 `aria2c` 生命週期測試 + 1 監聽防抖 E2E + 1 控制器 E2E + 1 繁中 100% i18n 覆蓋測試 |
| 靜態檢查（`cargo clippy --all-targets -- -D warnings`） | **0 警告** | `cargo fmt --check` 亦全數通過；生產代碼 0 處 `.unwrap()` / `.expect()` |
| 實機冒煙測試（Portable 模式） | **全部通過** | 視窗正常顯示（無黑色終端視窗、`aria2c` `MainWindowHandle = 0`）、自動初始化 `aria2.conf`/`aria2.session`、關閉後退出碼 0、殘留 `aria2c` 進程數 = 0 |

---

## 2. 手動驗收測試清單

### 2.1 首次啟動與配置安全初始化
- [ ] **標準模式啟動**：直接執行 `target\release\fluxdl.exe`：
  - 視窗秒開，標題為 `FluxDL`，**不彈出任何黑色終端視窗**。
  - 預設介面語言為**繁體中文**，左下/底部狀態列在 1–2 秒內顯示綠點與 `aria2 1.37.0`（或目前系統安裝版本）。
  - 檢查 `%APPDATA%\FluxDL\`，確認已自動產生 `aria2.conf`（含繁中分區註釋）與空白 `aria2.session`。
- [ ] **Portable 綠色版模式（選測）**：在獨立資料夾放入 `fluxdl.exe` 與空白檔案 `portable`，啟動後確認配置產生在 `<該資料夾>\data\`，不觸動 `%APPDATA%\FluxDL\`。
- [ ] **不覆寫既有配置**：在 `aria2.conf` 開頭新增自訂註釋（例如 `# my custom note`）與進階參數（例如 `disk-cache=64M`），重啟 FluxDL 後確認兩者完整保留。

### 2.2 前端修改 → `aria2.conf` 無損同步與熱生效
- [ ] 開啟「設置」頁面，修改「單任務分片數 (`split`)」為 `8`、「全局下載限速」為 `2M`、「代理伺服器」為 `http://127.0.0.1:7890`。
- [ ] 開啟 `aria2.conf`（可直接點擊頁面上的「開啟 `aria2.conf` 進階配置」按鈕）：
  - **僅有** `split`、`max-overall-download-limit`、`all-proxy`（原本為 `#all-proxy=`，應自動取消註釋並填入值）這三行被更新。
  - 所有其他空行、使用者註釋、縮排風格與進階參數（如 `disk-cache=64M`）**100% 原封不動**。
- [ ] 將「代理伺服器」清空並失焦/按 Enter：確認 `aria2.conf` 中 `all-proxy` 被改回 `#all-proxy=...`（註釋而非刪除行），同步狀態維持 `✓ 已同步`。
- [ ] 在「全局下載限速」輸入無效值（例如 `abc`）：欄位立即變紅並顯示格式錯誤提示，不會覆寫 `aria2.conf`。

### 2.3 外部編輯 `aria2.conf` → UI 與後端雙向同步
- [ ] 點擊「開啟 `aria2.conf` 進階配置」在系統編輯器（如記事本 / VS Code）中打開配置檔。
- [ ] **熱更新鍵同步**：將 `max-concurrent-downloads` 改為 `3` 並保存：
  - 約 400ms–1s 內，FluxDL 設置頁面的「最大同時下載任務數」自動更新為 `3`，且不觸發寫回死循環。
  - 同步狀態維持 `✓ 已同步`。
- [ ] **需重啟鍵偵測**：將 `rpc-listen-port=6800` 改為 `6801` 並保存：
  - 設置頁同步徽章變為 `⚠ 需重啟後端 (rpc-listen-port)`，「重啟後端」按鈕轉為強調樣式，左側「設置」導航出現提示點。
  - 點擊「重啟後端」後，狀態列短暫顯示「正在重啟 aria2…」並重新連線成功，徽章恢復 `✓ 已同步`。
- [ ] **語法錯誤容錯**：在 `aria2.conf` 末尾隨意輸入一行 `broken_line_no_equals` 並保存：
  - 軟體**不會崩潰**；頂部出現溫和提示橫幅指出行號與缺少 `=`，設置頁保留上次有效數值。
  - 刪除該錯誤行並保存後，橫幅自動消失，恢復 `✓ 已同步`。

### 2.4 下載任務管理
- [ ] **新建 HTTP/HTTPS 任務**：點擊「新建任務」，貼上測試連結（例如大型公開測試檔）並點「開始下載」：
  - 任務出現在「下載中」頁面，進度條平順更新，顯示已下載/總大小、即時速度與剩餘時間 (ETA)；底部狀態列即時顯示總速度與活動任務數。
- [ ] **單項與批次控制**：將滑鼠移至任務列上方，確認操作按鈕平順淡入；測試單項暫停/繼續、「全部暫停」/「全部開始」、點擊資料夾圖示可在檔案總管中選取該檔案。
- [ ] **Magnet / `.torrent` 支援**：在「新建任務」貼上 Magnet 連結或點擊「選擇 `.torrent` 檔案…」選取本地種子，確認可正常提交。
- [ ] **刪除任務（可選刪除本地檔案）**：
  - 刪除任務且**不勾選**「同時刪除本地檔案」→ 列表移除、本地檔案保留。
  - 刪除任務且**勾選**「同時刪除本地檔案」→ 列表移除、本地檔案與 `.aria2` 控制檔一併刪除，下載根目錄本身不受影響。

### 2.5 主題與語言切換
- [ ] 在「設置 → 外觀與語言」切換 **跟隨系統 / 淺色 / 深色**（或點左側欄底部快捷按鈕），確認全介面配色、邊框、按鈕即時平滑切換。
- [ ] 切換 **繁體中文 / English**，確認所有導航、按鈕、表單與狀態列文字即時切換。
- [ ] 關閉並重新開啟 FluxDL，確認上次選擇的主題與語言均已持久化於 `ui.ini`（且未污染 `aria2.conf`）。

### 2.6 優雅退出與無孤兒進程驗證
- [ ] **正常關閉**：點擊視窗右上角 `×`，視窗應立即隱藏，並在 1–3 秒內完全退出（期間發送 `aria2.shutdown` 觸發 `save-session`）。
- [ ] 在 PowerShell 執行：
  ```powershell
  Get-Process fluxdl, aria2c -ErrorAction SilentlyContinue
  ```
  確認輸出為**空**（無任何殘留 `aria2c` 進程）。
- [ ] **強殺防孤兒驗證（Windows Job Object）**：啟動 FluxDL 後，在 PowerShell 執行 `Stop-Process -Name fluxdl -Force`，1 秒內再執行 `Get-Process aria2c -ErrorAction SilentlyContinue`，確認作業系統已透過 Job Object 自動回收 `aria2c`。
- [ ] **Software 渲染器備援驗證（選測）**：在 PowerShell 執行：
  ```powershell
  $env:SLINT_BACKEND = "winit-software"; .\target\release\fluxdl.exe
  ```
  確認無 GPU / RDP 環境下亦可正常渲染操作。
