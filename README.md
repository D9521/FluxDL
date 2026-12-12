# FluxDL

<p align="center">
  <img src="assets/app-icon.png" width="96" height="96" alt="FluxDL Icon" />
</p>

<p align="center">
  <strong>極致輕量、現代極簡的桌面端下載管理器</strong><br />
  基於 <strong>aria2</strong>（後端）+ <strong>Rust</strong> + <strong>Slint</strong>（原生前端）打造
</p>

---

## 核心特色

- **極致輕量與超低記憶體**：無 Electron、無 WebView、無 Qt 執行環境，Windows Release 單檔約 **10.2 MB**；預設採用髒區域軟體渲染（免載入 GPU OpenGL 驅動），前景視窗僅約 **6–10 MB**，最小化至系統托盤時自動銷毀視窗並回收工作集，背景常駐記憶體低至 **< 1 MB**（工作管理員 Private Working Set）。
- **現代極簡介面**：參考 Linear 與 macOS 系統設定風格，支援**跟隨系統 / 淺色 / 深色**主題，內建**繁體中文 / English** 即時切換；設置頁面內建 **8 大分類快速導航分欄**，支援點擊定位與捲動聯動高亮。
- **完整日常設置與無損雙向同步**：
  - 設置頁面涵蓋 8 大分類與超過 40 項常用選項：**下載設定**（路徑、並發、連線、分片、斷點續傳、自動重命名、覆寫、預分配、磁碟快取、完整性校驗）、**速度限制**（全局／單任務限速與最低速保護）、**網路與連線**（代理、略過網域、自訂 Chrome UA、逾時與重試）、**BitTorrent**（做種比例／時間、DHT、PEX、LPD、最大節點、監聽埠、保存磁力種子、加密、自訂 Trackers）、**Aria2 RPC**、**一般行為**、**外觀與語言**與**進階配置**（Session 保存間隔、日誌層級、開啟配置資料夾）。
  - 進階用戶仍可直接點「開啟 `aria2.conf` 進階配置」用系統編輯器精調所有 aria2 參數。
  - 內建**行級無損修補引擎**與防抖檔案監聽：前端改設定 100% 保留原有註釋、空行與進階參數；外部編輯 `aria2.conf` 保存後自動熱更新至運行中的 `aria2c` 與介面，遇到語法錯誤亦不崩潰並保留上次有效狀態。
- **完整進程防護與背景常駐**：Windows 靜默啟動（無黑色終端視窗）、支援**最小化到右下角系統托盤**、**單實例防重複啟動**、**開機靜默自啟**、**下載完成系統通知**與**全部完成後自動休眠／60 秒延遲關機（可取消）**；退出時優雅執行 `aria2.shutdown` 保存 `aria2.session`，並搭配 `--stop-with-process` 與 Windows Job Object，杜絕殘留孤兒 `aria2c` 進程。
- **高頻順手體驗**：支援 HTTP / HTTPS 批次連結、Magnet 磁力連結與本地 `.torrent` 種子；支援「新建任務」自動帶入剪貼簿與**背景監聽剪貼簿下載連結**；可設定刪除任務預設勾選刪檔；快捷鍵（`Ctrl+N` / `Esc` / `Ctrl+Enter`）；「已完成」一鍵清除紀錄、雙擊直接開啟檔案與精準定位所在資料夾並選取檔案；失敗任務支援**點擊查看完整錯誤詳情**（含錯誤代碼、aria2 詳細錯誤訊息、來源網址、一鍵複製錯誤與重試）；即時檔名搜尋篩選與記憶視窗尺寸。

---

## 快速開始（Windows）

### 方式一：下載開箱即用包（推薦）

1. 前往本倉庫的 **Releases** 頁面下載 `FluxDL-v0.1.3-win64.zip`。
2. 解壓縮至任意資料夾（內含 `fluxdl.exe` 與 `aria2c.exe`）。
3. 直接雙擊 **`fluxdl.exe`** 即可使用，無需任何安裝步驟。

> **綠色免安裝（Portable）模式**：預設配置檔存放於 `%APPDATA%\FluxDL\`。若希望所有配置（`aria2.conf`、`aria2.session`、`ui.ini`）跟著程式資料夾走，只需在 `fluxdl.exe` 同級目錄建立以下**任一種標記**：
> - `portable` **資料夾** 或 `portable` 空白檔案
> - `portable.txt` 檔案
> - 或直接放入既有的 `data\aria2.conf`
>
> 此外，也可隨時在 **「設置 → 進階配置 → 配置檔案路徑」** 點擊 **「變更…」**，直接指定電腦中任意位置的 `aria2.conf`。

### 方式二：單獨使用 `fluxdl.exe`

FluxDL 啟動時會依序從以下位置自動尋找 `aria2c.exe`：
1. `fluxdl.exe` 同級目錄（優先）
2. 系統 `PATH` 環境變數（支援 Scoop `.shim` 自動解析）

若您本機尚未安裝 `aria2`，可任選其一：
```powershell
winget install aria2.aria2
# 或
scoop install aria2
```

---

## 日常使用指南

### 1. 新增與管理下載任務
- 點擊頂部 **「＋ 新建任務」**，可輸入多行 HTTP/HTTPS URL 或 `magnet:?...` 磁力連結（每行建立一個獨立任務），或點擊 **「選擇 `.torrent` 檔案…」** 匯入本地種子，並可自訂該任務的儲存位置。
- 將滑鼠移至任務列上方即可操作：**暫停 / 繼續**、**開啟所在資料夾**（精準開啟目錄並選取目標檔案）、**刪除**（可勾選是否同時安全刪除本地檔案與 `.aria2` 控制檔）。
- 若下載失敗，可直接**點擊失敗任務列**或右側 **「檢視錯誤詳情」** 圖示，查看完整的錯誤代碼、aria2 詳細錯誤訊息與來源網址，並支援一鍵複製錯誤或直接重試。

### 2. 搭配瀏覽器擴充套件自動接管下載（RPC）
FluxDL 內建 Aria2 RPC 設定與即時端點顯示，可直接搭配 **Aria2 Explorer**、**Aria2 for Chrome** 或 **AriaNg** 等工具：

1. 在 FluxDL 開啟 **「設置 → ARIA2 RPC」**。
2. 開啟 **「允許跨域存取（CORS）」**。
3. 點擊 **「隨機生成」** 產生固定 RPC 密鑰（或自行輸入），接著點擊卡片底部的 **「重啟後端」** 使設定生效。
4. 在瀏覽器擴充套件的設定中，填入：
   - **RPC 位址**：複製 FluxDL 顯示的「目前 RPC 端點」（預設 `http://127.0.0.1:6800/jsonrpc`）
   - **RPC 密鑰**：貼上步驟 3 設定的密鑰
5. 儲存後，瀏覽器點擊下載即可自動轉交給 FluxDL 多線程高速下載。

### 3. 進階配置與雙向同步
- 點擊 **「設置 → 進階配置 → 開啟 `aria2.conf` 進階配置」** 即可用系統預設編輯器（如 VS Code、記事本）直接編輯完整設定檔。
- 支援熱更新的選項（例如 `split`、`max-overall-download-limit`、`bt-tracker` 等）存檔後約 400ms 內自動推送生效；無法熱更新的啟動選項（例如 `rpc-listen-port`、`rpc-secret`）會自動提示「需重啟後端」，一鍵即可平滑重啟。

---

## 從原始碼編譯

### 環境需求
- **Rust**：Stable 工具鏈（Edition 2024，測試於 Rust 1.100.1 MSVC）
- **Windows**：Visual Studio 2022 Build Tools（含 C++ 工作負載與 Windows SDK `rc.exe`）
- **aria2**：系統 PATH 或程式同級目錄中有 `aria2c.exe`

### 編譯與測試指令
```powershell
# 執行全部單元測試與整合測試（含真實 aria2c 生命週期與 i18n 覆蓋測試）
cargo test

# 靜態檢查
cargo clippy --all-targets -- -D warnings

# 建置最佳化 Release 單檔（輸出至 target\release\fluxdl.exe）
cargo build --release
```

> **渲染器說明**：預設優先使用 Slint 內建 **Software 髒區域局部渲染器**，完全免載入 GPU OpenGL 驅動，大幅降低記憶體佔用（約 6–10 MB）並兼顧無 GPU / 遠端桌面環境；若需啟用 OpenGL 渲染，可透過環境變數 `$env:SLINT_BACKEND = "winit-femtovg"` 手動指定。

---

## 專案文件

- 架構設計：[docs/ARCHITECTURE.md](docs/ARCHITECTURE.md)
- 階段規格：[docs/specs/PHASE2_SPEC.md](docs/specs/PHASE2_SPEC.md)、[docs/specs/PHASE3_SPEC.md](docs/specs/PHASE3_SPEC.md)
- 驗收清單：[docs/ACCEPTANCE.md](docs/ACCEPTANCE.md)

---

## 更新日誌

### v0.1.3
- **深度運行記憶體優化（前景降幅 > 90%，托盤常駐 < 1 MB）**：
  - **預設切換為 Slint 髒區域軟體渲染器**：避免載入 Windows GPU OpenGL ICD 驅動（省下約 60–100 MB 記憶體開銷），前景視窗記憶體從 70+ MB 大幅降至約 **6–10 MB**（仍保留 `SLINT_BACKEND=winit-femtovg` 手動覆寫）。
  - **系統托盤自動銷毀視窗與按需重建**：關閉視窗縮至托盤時完整釋放 `MainWindow`、畫面緩衝、元件樹與任務快取，並呼叫 Win32 `HeapCompact` 與 `SetProcessWorkingSetSize` 回收工作集，托盤常駐記憶體低至 **~0.3–1 MB**；`--minimized` 開機自啟時零 GUI 視窗待命，點擊托盤或單實例喚醒時瞬時重建並還原狀態。
  - **後台節流與零複製優化**：托盤狀態下閒置輪詢降頻至 10 秒並跳過 UI 快照建構（仍完整保留下載完成通知與自動休眠／關機偵測）；設置頁與新建任務彈窗改為延遲掛載；移除 JSON-RPC 輪詢結果整樹複製。

### v0.1.2
- **大幅擴充日常實用設定（新增 30 項選項，升級為 8 大分類導航）**：
  - **下載設定**：新增斷點續傳、自動重新命名重複檔案、允許覆寫已存在檔案、檔案預分配方式（`none`/`trunc`/`prealloc`/`falloc`）、磁碟快取大小與下載後完整性驗證。
  - **速度限制**：新增單任務下載限速、單任務上傳限速與最低速度保護。
  - **網路與連線**：獨立分類，新增略過代理網域清單（`no-proxy`）、自訂 User-Agent（含一鍵填入 Chrome UA）、連線逾時、最大重試次數與重試等待間隔。
  - **BitTorrent**：獨立分類，新增最大做種時間、DHT、PEX、LPD、單任務最大節點數、BT 監聽埠範圍、保存磁力為 `.torrent`、強制 BT 加密與自訂 Trackers 清單。
  - **一般行為**：新增「開啟新建視窗自動帶入剪貼簿」開關、「背景監聽剪貼簿下載連結」、刪除任務預設勾選「同時刪除本地檔案」，以及「全部下載完成後自動休眠／60 秒延遲關機（支援一鍵取消）」。
  - **進階配置**：新增 Session 自動保存間隔、aria2 日誌層級與「開啟配置資料夾」快捷按鈕。
- **控制項體驗升級**：數值微調元件支援直接點擊鍵盤輸入數字與自訂步進。

### v0.1.1
- **修復開啟檔案所在位置**：正規化 Windows 路徑分隔符並改用原生 Win32 `SHOpenFolderAndSelectItems`（含 `explorer.exe` 參數修正與上層目錄安全回退），解決開啟檔案位置時誤開「此電腦」或直接點進 `.zip` 壓縮檔的問題。
- **新增下載錯誤詳情彈窗**：完整呈現 `aria2` 回報的錯誤代碼、本地化原因與原始錯誤訊息，支援點擊失敗任務列或詳情按鈕檢視、一鍵複製錯誤資訊與直接重試。
- **設置新增分類快速導航分欄**：設置頁面左側新增 7 大分類快速導航列，支援點擊快速跳轉、捲動自動聯動高亮與狀態提醒指示點。

### v0.1.0
- 初始發佈：支援多協定下載、無損 `aria2.conf` 雙向同步、Aria2 RPC 設定、系統托盤常駐、單實例喚醒、開機自啟與綠色免安裝模式。

---

## 授權條款（License）

- 本專案使用 [Slint](https://slint.dev/) 開源授權（**GPL-3.0**），FluxDL 原始碼亦以 **GPL-3.0** 釋出。
- 發佈壓縮包所隨附之 `aria2c.exe` 來自官方 [aria2](https://github.com/aria2/aria2) 專案，依 **GPL-2.0-or-later（含 OpenSSL 例外條款）** 授權，完整授權條文隨附於發佈包中。
