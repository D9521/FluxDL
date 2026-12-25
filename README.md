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

- **極致輕量與超低記憶體**：無 Electron、無 WebView、無 Qt 執行環境，Windows Release 單檔約 **11.8 MB**；預設採用髒區域軟體渲染（免載入 GPU OpenGL 驅動），前景視窗僅約 **6–10 MB**，最小化至工作列或縮入系統托盤時自動降頻輪詢並釋放快取／回收工作集，背景常駐記憶體低至 **< 1 MB**（工作管理員 Private Working Set）。
- **硬體友善與節能設計**：設定檔（`aria2.conf` / `ui.ini`）寫入前自動執行內容差異比對與防抖合併，杜絕無變更重複寫盤與 `fsync` 傷 SSD；閒置畫面無變更時跳過 UI 重繪派發；未啟用剪貼簿監聽時零定時喚醒，啟用後採 Win32 `GetClipboardSequenceNumber` 零鎖定快檢。
- **現代極簡介面**：參考 Linear 與 macOS 系統設定風格，支援**跟隨系統 / 淺色 / 深色**主題，內建**繁體中文 / English** 即時切換；設定頁面內建 **8 大分類快速導航分欄與中英雙語關鍵字搜尋**，支援點擊跳轉並短暫高亮定位；核心元件支援鍵盤焦點操作與無障礙標籤。
- **完整日常設定與無損雙向同步**：
  - 設定頁面涵蓋 8 大分類與超過 37 項常用選項：**下載設定**（路徑、並發、連線、分片、斷點續傳、自動重命名、覆寫、預分配、磁碟快取、完整性校驗）、**速度限制**（全域／單任務限速與最低速保護，並支援狀態列一鍵快捷下載／上傳限速與自訂輸入）、**網路與連線**（代理、略過網域、自訂 Chrome UA、逾時與重試）、**BitTorrent**（做種比例／時間、DHT、PEX、LPD、最大節點、監聽埠、保存磁力種子、加密、自訂與一鍵更新公開 Trackers）、**Aria2 RPC**（一鍵配置瀏覽器接管精靈）、**一般行為**、**外觀與語言**與**進階配置**（GitHub 自選模式自動更新、Session 保存間隔、日誌層級、開啟配置資料夾）。
  - 進階用戶仍可直接點「開啟 `aria2.conf` 進階配置」用系統編輯器精調所有 aria2 參數。
  - 內建**行級無損修補引擎**與防抖檔案監聽：前端改設定 100% 保留原有註釋、空行與進階參數；外部編輯 `aria2.conf` 保存後自動熱更新至運行中的 `aria2c` 與介面，遇到語法錯誤亦不崩潰並保留上次有效狀態。
- **完整進程防護與背景常駐**：Windows 靜默啟動（無黑色終端視窗）、支援**最小化到右下角系統托盤（懸停即時顯示速度與活動任務數）**、**Windows 工作列圖示進度條**、**單實例防重複啟動與 `WM_COPYDATA` 命令列／拖放參數轉交**、**開機靜默自啟**、**下載完成系統通知**與**全部完成後自動休眠／60 秒延遲關機（可取消）**；退出時優雅執行 `aria2.shutdown` 保存 `aria2.session`，並搭配 `--stop-with-process` 與 Windows Job Object，杜絕殘留孤兒 `aria2c` 進程。
- **高頻順手體驗**：所有彈窗皆支援**滑鼠拖曳移動（自動邊界夾限，雙擊標題列重置置中）**；支援 HTTP / HTTPS / FTP 批次連結、Magnet 磁力連結與本地 `.torrent` 種子，內建高度自由的**可摺疊單任務進階選項**（自訂檔名、單任務限速、最小分片、連線數／分片數、`checksum` 檔案校驗、自訂 `User-Agent` 含 Chrome 預設、`Referer`、`Cookie`、多行自訂 HTTP 標頭、HTTP Basic 驗證、單任務代理、新增後先暫停與覆寫同名檔案，並記憶最近 5 個儲存資料夾）；支援**完整任務詳情彈窗**與 **BT／磁力多檔案選擇性下載（全選／取消全選／反選與未套用提醒）**、分頁獨立搜尋、狀態篩選膠囊與多維度排序（下載中／已完成皆支援）、一鍵重試／清除全部失敗、等待任務置頂插隊；已完成項目支援檔案失效提示、重新下載與複製本機路徑；齊全的全域快捷鍵（`Ctrl+N` / `Ctrl+F` / `Ctrl+1..3` / `Ctrl+,` / `Ctrl+Shift+P` / `Esc` / `Ctrl+Enter`）。
- **可自選的 GitHub 自動更新**：支援在設定中自由切換**僅手動 / 自動提示 / 自動更新**三種模式，直接透過受管 `aria2c` 從 GitHub Releases 拉取最新版並驗證（大小、SHA-256、Zip-Slip 與 PE 檔頭）覆蓋更新，完整保留個人設定與 `aria2.conf` / `aria2.session`。

---

## 快速開始（Windows）

### 方式一：下載開箱即用包（推薦）

1. 前往本倉庫的 **[Latest Releases](https://github.com/D9521/FluxDL/releases/latest)** 頁面下載最新版的 `FluxDL-v*-win64.zip`。
2. 解壓縮至任意資料夾（內含 `fluxdl.exe` 與 `aria2c.exe`）。
3. 直接雙擊 **`fluxdl.exe`** 即可使用，無需任何安裝步驟。

> **綠色免安裝（Portable）模式**：預設配置檔存放於 `%APPDATA%\FluxDL\`。若希望所有配置（`aria2.conf`、`aria2.session`、`ui.ini`）跟著程式資料夾走，只需在 `fluxdl.exe` 同級目錄建立以下**任一種標記**：
> - `portable` **資料夾** 或 `portable` 空白檔案
> - `portable.txt` 檔案
> - 或直接放入既有的 `data\aria2.conf`
>
> 此外，也可隨時在 **「設定 → 進階配置 → 配置檔案路徑」** 點擊 **「變更…」**，直接指定電腦中任意位置的 `aria2.conf`。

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

1. 在 FluxDL 開啟 **「設定 → ARIA2 RPC」**。
2. 直接點擊 **「一鍵啟用瀏覽器接管設定」**（自動開啟 CORS 並於尚未設定密鑰時產生固定 24 碼 RPC 密鑰），接著點擊卡片底部的 **「重啟後端」** 使設定生效。
3. 在瀏覽器擴充套件的設定中，填入：
   - **RPC 位址**：複製 FluxDL 顯示的「目前 RPC 端點」（預設 `http://127.0.0.1:6800/jsonrpc`）
   - **RPC 密鑰**：貼上步驟 2 設定的密鑰
4. 儲存後，瀏覽器點擊下載即可自動轉交給 FluxDL 多線程高速下載。

### 3. 進階配置與雙向同步
- 點擊 **「設定 → 進階配置 → 開啟 `aria2.conf` 進階配置」** 即可用系統預設編輯器（如 VS Code、記事本）直接編輯完整設定檔。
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

# 建置並封裝 Windows Release 壓縮包與 SHA256SUMS（輸出至 dist\）
.\scripts\package-release.ps1
```

> **渲染器說明**：預設優先使用 Slint 內建 **Software 髒區域局部渲染器**，完全免載入 GPU OpenGL 驅動，大幅降低記憶體佔用（約 6–10 MB）並兼顧無 GPU / 遠端桌面環境；若需啟用 OpenGL 渲染，可透過環境變數 `$env:SLINT_BACKEND = "winit-femtovg"` 手動指定。

---

## 專案文件

- 架構設計：[docs/ARCHITECTURE.md](docs/ARCHITECTURE.md)
- 階段規格：[docs/specs/PHASE2_SPEC.md](docs/specs/PHASE2_SPEC.md)、[docs/specs/PHASE3_SPEC.md](docs/specs/PHASE3_SPEC.md)
- 驗收清單：[docs/ACCEPTANCE.md](docs/ACCEPTANCE.md)

---

## 更新日誌

### v0.2.0
- **彈窗互動與輸入介面全面革新**：
  - **全彈窗支援滑鼠拖曳移動**：抽出共用彈窗元件（`DraggableDialogCard`、`DialogHeader`、`DialogFooter`），新建任務、任務詳情、刪除確認與清空紀錄彈窗皆支援按住標題列或空白處自由拖曳，自動邊界夾限防移出視窗，雙擊標題列即可快速重置回置中；所有固定高度標題列與頁腳皆採顯式垂直置中與對稱內距。
  - **捲軸安全槽與版面零越界**：修復 `NewTaskDialog`、`TaskDetailDialog` 與設定搜尋結果 `ScrollView` 捲軸壓到文字框／按鈕右邊框的問題，並修正新建任務收合預設高度與最近資料夾標籤窄寬限制。
  - **自製 `FluxTextArea` 與半透明提示語**：以自製多行輸入框取代 Fluent 預設 `TextEdit`，統一邊框與焦點樣式，全面採用半透明 `Theme.placeholder` 樣式呈現起始提示語，避免與真實輸入內容混淆。
- **單任務進階下載選項大幅擴充**：
  - 拆出獨立 `NewTaskAdvancedPanel` 與 Rust 邊界驗證模組 `task_options`，將進階選項由 5 項拓展至 **15 項**，分為三大分組：
    - **檔案與傳輸參數**：自訂檔名（`out`）、單任務限速（`max-download-limit`）、最小分片大小（`min-split-size`）、單伺服器連線數（`max-connection-per-server`）、分片數（`split`）、檔案校驗（`checksum`，支援 `sha-256` / `sha-512` / `sha-1` / `md5` / `adler32`）。
    - **HTTP 標頭與驗證**：自訂 `User-Agent`（附一鍵套用 `Chrome` UA）、`Referer`、`Cookie`、多行自訂 HTTP 標頭（如 `Authorization: Bearer ...`）、HTTP Basic 帳號與密碼（`http-user` / `http-passwd`）。
    - **代理與任務行為**：單任務代理（`all-proxy`）、新增後先暫停（`pause=true`）、覆寫同名檔案（`allow-overwrite=true` + `auto-file-renaming=false`）。
- **硬體友善與極致節能強化（護 SSD / 降 CPU 喚醒 / 釋放閒置記憶體）**：
  - **防無意義寫盤與防抖合併**：`ui.ini` 儲存前比對內容無變化直接略過寫盤與 `fsync`，並於控制器層加入 `500ms` 合併防抖（退出時自動強制落盤），大幅減少 SSD 寫入放大。
  - **零空轉剪貼簿監聽**：未開啟背景剪貼簿監聽時完全停用定時器（0 次喚醒）；啟用後改採 Win32 `GetClipboardSequenceNumber` 零鎖定快檢並依前後景動態調整輪詢間隔（前景 `1.2s` / 背景與最小化 `2.5s`）。
  - **視窗最小化感知與閒置快照去重**：透過原生 `WM_SIZE` 偵測視窗最小化，自動降頻輪詢（閒置 `15s` / 背景下載 `2s`）、釋放可重建快取並回收 Windows 工作集；畫面閒置無變更時略過重複快照派發；異常退出時補齊最多 2 秒有界等待以確保 `aria2.saveSession` 落盤。
  - 自動化測試擴充至 **126 項**，全數通過 `cargo fmt`、`cargo clippy --all-targets -- -D warnings` 與完整單元／整合／E2E／翻譯覆蓋測試。

### v0.1.5
- **安全與穩定性全面硬化**：
  - **自動更新防線升級**：補齊 SHA-256 校驗、防 Zip-Slip 目錄穿越檢查、HTTPS 網域白名單驗證、PowerShell 更新腳本分階段安全替換與回滾保護。
  - **RPC 與本機刪除安全強化**：開啟遠端／CORS RPC 時自動防禦弱密鑰並產生 24 碼強密鑰；HTTP/1.1 RPC 傳輸層加入回應大小上限與嚴格 `Content-Length`／Chunked 解析；刪除本機檔案加強符號連結與 BT 檔名路徑穿越防護。
  - **零 panic 靜態硬化與測試覆蓋**：於 `Cargo.toml` 啟用嚴格 lint（禁止非測試碼 `.unwrap()` / `.expect()` / `panic!()` 與 `unsafe_code`），自動化測試擴充至 **123 項**（涵蓋 RPC 傳輸、刪除安全、控制器模擬、i18n 覆蓋與設定 Schema 一致性）。
- **互動體驗、無障礙與設定介面打磨**：
  - **狀態列快捷限速升級**：支援點擊 `↓` / `↑` 切換下載／上傳限速與自訂限速輸入，經格式驗證並由後端套用成功後回報 Toast。
  - **BT 選檔與清單操作**：任務詳情新增載入中佔位狀態、BT 檔案「全選／取消全選／反選」與未套用變更關閉確認提醒；「下載中」與「已完成」搜尋關鍵字獨立保存，空篩選頁支援一鍵「清除篩選」，「已完成」頁補齊排序切換。
  - **鍵盤焦點、無障礙與 Tooltip**：核心互動元件補齊 `FocusScope`（`Space` / `Enter` / 方向鍵）、無障礙角色與標籤，純圖示按鈕全面加上懸停／焦點 Tooltip；刪除與清空確認彈窗支援 `Enter` 確認、`Esc` 取消；新建任務拒絕純空白輸入。
  - **設定頁面版面重整與多行不截斷**：長欄位（預設下載資料夾、代理伺服器、略過代理清單、自訂 User-Agent、目前 RPC 端點、RPC 密鑰）與多選項分段控制（檔案預分配、日誌層級）改採全寬上下堆疊佈局；修復 Slint `SettingRow` 固定最小高度導致多行說明文字越過分隔線的問題；統一繁體中文術語並移除過時翻譯與 UI 死碼。
- **工程化與發佈完善**：
  - 拆分超過 800 行的核心模組與 Slint 設定介面以提升可維護性；補齊根目錄 `LICENSE`（GPL-3.0）、Windows `VS_VERSION_INFO` 版本資源、GitHub Actions CI 工作流與一鍵封裝發佈腳本（`scripts/package-release.ps1`）。

### v0.1.4
- **15 項全面使用體驗改進（維持前景 ~6–10 MB / 托盤 < 1 MB 低記憶體基準）**：
  - **新建任務進階選項與最近目錄**：支援可摺疊進階選項（自訂存檔檔名、`Referer`、`Cookie`、單任務代理、單任務最大連線數），並自動記憶最近使用的 5 個儲存資料夾一鍵切換。
  - **命令列與拖放接管（單實例轉交）**：支援命令列參數或拖放 `.torrent`／`http(s)`／`ftp`／`magnet` 連結啟動；已有實例運行時透過 `WM_COPYDATA` 無縫轉交並預填開啟新建任務對話框。
  - **完整任務詳情與 BT 選擇性下載**：按需查詢 `tellStatus` / `getFiles` 顯示即時速度、上傳量、連線數、BT 做種數、完整路徑、來源網址、GID / InfoHash、失敗錯誤診斷與分檔清單；多檔未完成任務支援勾選指定檔案即時套用（`select-file`）。
  - **任務佇列管理升級**：新增狀態篩選膠囊（全部／下載中／已暫停／失敗，附數量）與排序切換（預設／進度／速度／大小／名稱）；新增「重試全部失敗」「清除失敗」批次按鈕與等待／暫停任務「置頂優先」插隊。
  - **即時狀態控制與桌面回饋**：狀態列新增一鍵快捷限速選單（`0` / `500K` / `2M` / `5M` / `10M`，即時熱更新並同步至 `aria2.conf`）；系統托盤懸停即時顯示下載速度與活動任務數（背景零視窗喚醒）；Windows 工作列圖示進度條（原生 COM `ITaskbarList3`）；「已完成」新增檔案不存在提示、複製本機路徑與一鍵重新下載；補齊全域快捷鍵（`Ctrl+F`、`Ctrl+1/2/3`、`Ctrl+,`、`Ctrl+Shift+P`）。
  - **設定體驗與生態工具**：設定左側欄新增中英雙語即時關鍵字搜尋（點擊跳轉並短暫高亮）；Aria2 RPC 新增「一鍵啟用瀏覽器接管設定」；BitTorrent 新增「一鍵更新公開 Trackers」（透過受管 `aria2c` 拉取 `ngosang/trackerslist` 與備援鏡像並自動套用）。
- **可自選的 GitHub 自動更新**：
  - 新增三段式更新策略（`僅手動` / `自動提示` / `自動更新`，持久化於 `ui.ini`），支援從 GitHub Releases（`D9521/FluxDL`）零依賴拉取最新版、校驗 PE 檔頭與目錄權限、原子備份覆蓋並自動重啟，完整保留個人設定檔與下載工作階段。

### v0.1.3
- **深度運行記憶體優化（前景降幅 > 90%，托盤常駐 < 1 MB）**：
  - **預設切換為 Slint 髒區域軟體渲染器**：避免載入 Windows GPU OpenGL ICD 驅動（省下約 60–100 MB 記憶體開銷），前景視窗記憶體從 70+ MB 大幅降至約 **6–10 MB**（仍保留 `SLINT_BACKEND=winit-femtovg` 手動覆寫）。
  - **系統托盤自動銷毀視窗與按需重建**：關閉視窗縮至托盤時完整釋放 `MainWindow`、畫面緩衝、元件樹與任務快取，並呼叫 Win32 `HeapCompact` 與 `SetProcessWorkingSetSize` 回收工作集，托盤常駐記憶體低至 **~0.3–1 MB**；`--minimized` 開機自啟時零 GUI 視窗待命，點擊托盤或單實例喚醒時瞬時重建並還原狀態。
  - **後台節流與零複製優化**：托盤狀態下閒置輪詢降頻至 10 秒並跳過 UI 快照建構（仍完整保留下載完成通知與自動休眠／關機偵測）；設定頁與新建任務彈窗改為延遲掛載；移除 JSON-RPC 輪詢結果整樹複製。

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
- **設定新增分類快速導航分欄**：設定頁面左側新增 7 大分類快速導航列，支援點擊快速跳轉、捲動自動聯動高亮與狀態提醒指示點。

### v0.1.0
- 初始發佈：支援多協定下載、無損 `aria2.conf` 雙向同步、Aria2 RPC 設定、系統托盤常駐、單實例喚醒、開機自啟與綠色免安裝模式。

---

## 授權條款（License）

- 本專案使用 [Slint](https://slint.dev/) 開源授權（**GPL-3.0**），FluxDL 原始碼亦以 **GPL-3.0** 釋出。
- 發佈壓縮包所隨附之 `aria2c.exe` 來自官方 [aria2](https://github.com/aria2/aria2) 專案，依 **GPL-2.0-or-later（含 OpenSSL 例外條款）** 授權，完整授權條文隨附於發佈包中。
