# FluxDL 架構設計文件

> **FluxDL**：基於 **aria2**（受管本機後端）+ **Rust**（Edition 2024）+ **Slint 1.19**（原生前端）打造的 Windows-First 極致輕量桌面下載管理器。
> 產品定位、Non-Goals 與品質不變量見 [PRODUCT.md](../PRODUCT.md)；編碼紅線見 [CODING_GUIDE.md](CODING_GUIDE.md)；驗收標準見 [ACCEPTANCE.md](ACCEPTANCE.md)。

---

## 1. 分層架構與單向依賴邊界（嚴格 DAG）

FluxDL 採「**雙目標解耦（Library / Binary）＋ 雙執行緒單 Actor**」架構，所有模組依賴嚴格維持單向無環（DAG）：

```text
┌─────────────────────────────────────────────────────────────────────────┐
│  Binary Target (fluxdl.exe) — Slint UI 主執行緒 + Windows 原生殼層       │
│  ui/ (Slint) ◄──► bridge/ (callbacks / sync / sink) ◄──► host.rs        │
│                   win_shell/ (tray / taskbar / file_drop / single_inst) │
│                   main.rs (啟動組裝與渲染器選擇)                          │
└───────────────────────────────┬─────────────────────────────────────────┘
                                │ Command (bounded 256) / UiEvent (UiSink)
┌───────────────────────────────▼─────────────────────────────────────────┐
│  Library Target (src/lib.rs) — 零 Slint 依賴，Tokio current_thread Actor│
│                                                                         │
│     view/ (diff / filter / settings_search)                             │
│       │                                                                 │
│       ▼                                                                 │
│     app/ (controller / command / event / format / prefs / detail /      │
│           task_options / delete / trackers / updater / temp_fetch)      │
│       ├──► config_sync/ (無損 conf / atomic / schema / watcher)          │
│       ├──► process_manager/ (spawn / locate / Win32 Job Object)         │
│       │       └──► rpc_client/ (僅限 127.0.0.1 HTTP/1.1 keep-alive)     │
│       ├──► rpc_client/                                                  │
│       └──► platform/ (無視窗 Win32 基礎能力：autostart/clipboard/shell)   │
└─────────────────────────────────────────────────────────────────────────┘
```

### 硬性邊界規則
1. **核心零 Slint 依賴**：`src/lib.rs` 匯出的所有模組均不依賴 `slint`，可獨立執行單元、整合與 E2E 測試。
2. **嚴格單向依賴**：`view -> app`（純上層投影與搜尋，`app` 不得反向依賴 `view`）；`bridge` 僅透過 `Command` / `UiEvent` 與 `app` 互動，不直連底層 `process_manager`。
3. **本機單實例邊界**：`rpc_client` 傳輸層嚴格限定 `127.0.0.1`（對齊 `PRODUCT.md` 只管本機單一受管 `aria2c` 之定位）。
4. **殼層職責分離**：`src/platform/` 封裝無視窗 OS 基礎能力（剪貼簿、開機自啟、Shell 開檔／休眠）；`src/win_shell/` 封裝綁定 HWND / 托盤 / 工作列的 GUI 原生殼層。

---

## 2. 專案目錄結構

```text
FluxDL/
├── PRODUCT.md                         # 1 頁紙產品定義（目標用戶、場景、Non-Goals 與品質底線）
├── Cargo.toml                         # 套件中繼資料、精簡依賴、release profile、[lints] 靜態防線
├── clippy.toml                        # Clippy 閾值（cognitive-complexity <= 15、too-many-lines <= 60）
├── build.rs                           # slint-build 編譯 ui/app.slint + Windows 圖示/版本資源（release 缺 rc.exe 阻斷）
├── LICENSE                            # GNU GPL-3.0-only 完整條文
├── .github/workflows/ci.yml           # Windows CI（fmt --check / clippy -D warnings / cargo test）
├── scripts/package-release.ps1        # Release 建置、壓縮打包與 SHA256SUMS 產生腳本
├── assets/
│   ├── app.ico / app-icon.png         # 應用程式圖示
│   ├── fluxdl.rc                      # Windows ICON + VS_VERSION_INFO 資源腳本
│   └── screenshots/                   # README 實機介面截圖
├── ui/
│   ├── app.slint                      # MainWindow：佈局組裝、全域快捷鍵、分組設定屬性與 callbacks
│   ├── theme.slint                    # Design Tokens（global Theme）、資料與設定分組結構體
│   ├── icons/                         # 向量 SVG 圖示
│   ├── translations/zh_TW/LC_MESSAGES/
│   │   └── fluxdl.po                  # 內嵌繁體中文（台灣術語）翻譯，受 i18n 覆蓋率測試鎖定
│   ├── components/
│   │   ├── controls.slint             # FluxButton / FluxIconButton(含 Tooltip) / FluxTextField / FluxNumberStepper / FluxCheckbox / FluxSwitch / FluxSegmented
│   │   ├── dialog_chrome.slint        # 共用可拖曳彈窗外框（DraggableDialogCard / DialogHeader / DialogFooter，邊界夾限＋雙擊重置）
│   │   ├── text_area.slint            # 自製多行輸入框 FluxTextArea（統一邊框焦點與半透明提示語）
│   │   ├── new_task_dialog.slint      # 新建任務彈窗（批次 URL/Magnet、.torrent、最近 5 個目錄）
│   │   ├── new_task_advanced.slint    # 可摺疊單任務進階選項面板（15 項選項分 3 組）
│   │   ├── task_detail_dialog.slint   # 任務詳情與 BT 多檔選擇性下載（全選/反選/未套用提醒）
│   │   ├── confirm_dialog.slint       # 刪除／清除已完成確認對話框（Enter 確認 / Esc 取消）
│   │   ├── error_detail_dialog.slint  # ErrorReason 錯誤代碼本地化對照表
│   │   ├── sidebar.slint / toolbar.slint / status_bar.slint / throttle_popup.slint
│   │   └── banner.slint / toast.slint / task_row.slint / task_context_menu.slint
│   └── pages/
│       ├── downloads.slint / completed.slint / settings.slint
│       └── settings/{common,downloads_speed,network_bt,rpc_behavior_advanced}.slint
├── src/
│   ├── lib.rs                         # 核心函式庫匯出（零 Slint 依賴）
│   ├── main.rs                        # 單實例入口、Software 優先渲染器選擇、啟動組裝與優雅退出協調
│   ├── host.rs                        # WindowHost：懶建立視窗、托盤 50ms 銷毀重建、WM_SIZE 最小化感知與零空轉剪貼簿監聽
│   ├── win_shell/
│   │   ├── mod.rs
│   │   ├── tray.rs                    # 系統托盤圖示、動態懸停提示與右鍵選單
│   │   ├── taskbar.rs                 # Windows 工作列進度條（COM ITaskbarList3）
│   │   ├── file_drop.rs               # Windows 原生檔案拖放（WM_DROPFILES）與 WM_SIZE 最小化監聽
│   │   └── single_instance.rs         # Named Mutex 單實例鎖與 WM_COPYDATA 參數轉交
│   ├── bridge/
│   │   ├── mod.rs                     # SharedUiState、UI 執行緒差量同步、視窗還原與有界 send_cmd
│   │   ├── sink.rs                    # SlintUiSink：跨執行緒 UiEvent → Slint event loop
│   │   ├── selection.rs               # 多選、Shift 範圍選取、方向鍵導航與批次動作
│   │   ├── sync/
│   │   │   ├── mod.rs                 # 共用同步輔助、最近目錄／搜尋結果／啟動載荷投影
│   │   │   ├── tasks.rs               # TaskRow / TaskDetail / TaskFileRow 模型差量更新與轉換
│   │   │   ├── settings.rs            # 37+ 設定鍵差量映射至 Slint 分組結構體
│   │   │   └── status.rs              # Backend / Sync / Update 橫幅與 Notice Toast 轉換
│   │   └── callbacks/
│   │       ├── mod.rs                 # 模型初始化與 callback 接線入口
│   │       ├── tasks.rs               # 分頁搜尋/排序、新建任務、詳情與 BT 選檔、系統開啟檔案
│   │       ├── settings.rs            # 設定套用、bt-tracker 正規化、快捷限速與 conf 管理
│   │       └── prefs.rs               # 桌面偏好、開機自啟、更新控制、關機取消與語言切換
│   ├── app/
│   │   ├── mod.rs
│   │   ├── command.rs                 # UI → Controller 有界命令（容量 256）與 TaskOptions 匯出
│   │   ├── task_options.rs            # 15 項單任務進階選項之邊界解析與 aria2 參數轉換
│   │   ├── event.rs                   # Controller → UI 結構化事件與 Notice 列舉
│   │   ├── format.rs                  # 純文字位元組、速率與 ETA 格式化
│   │   ├── prefs.rs                   # ui.ini 偏好讀寫（內容差異比對防無意義寫盤）
│   │   ├── delete.rs                  # 安全本地檔案刪除（路徑逃逸防護、symlink 僅刪連結本身）
│   │   ├── detail.rs                  # 任務詳情組裝與 select-file 格式化
│   │   ├── trackers.rs                # 公開 BT Trackers 清單解析與正規化
│   │   ├── temp_fetch.rs              # 透過受管 aria2c 執行內部暫存下載並以 internal_gids 隔離
│   │   ├── updater_verify.rs          # ZIP 路徑穿越/symlink 檢查、SHA-256 與 PE 檔頭校驗
│   │   ├── updater/{mod,github,script}.rs
│   │   └── controller/
│   │       ├── mod.rs                 # 單一 Actor 主迴圈（tokio::select!、有界通道、500ms ui.ini 防抖）
│   │       ├── lifecycle.rs           # aria2c 啟動、就緒探測、崩潰自動恢復、conf 切換與優雅停機
│   │       ├── snapshot.rs            # 輪詢快照投影、閒置快照去重、CompletionTracker 與 TaskView 轉換
│   │       ├── tasks.rs               # 任務控制、重試、批次操作、詳情查詢與刪除
│   │       ├── config.rs              # 設定雙向套用、強密鑰生成、LAN/CORS 防護與熱更新補送
│   │       └── background.rs          # 非阻塞背景任務（Tracker 拉取、更新檢查與暫存）
│   ├── config_sync/
│   │   ├── mod.rs                     # ConfigSync 門面：load / apply_ui_changes / reload / diff
│   │   ├── document.rs                # 行級無損解析器與修補器（保留註釋、空行、CRLF/BOM）
│   │   ├── atomic.rs                  # 原子寫入（tmp → sync_all → rename，含 Windows 鎖檔重試）
│   │   ├── watcher.rs                 # 父目錄監聽 + 有界通道（32/4）+ 400ms 防抖合併
│   │   ├── template.rs                # 首次啟動預設 aria2.conf / aria2.session 安全生成與 Portable 解析
│   │   └── schema/{mod,validators,hot_keys}.rs
│   ├── rpc_client/{mod,transport,methods,types}.rs
│   ├── process_manager/{mod,locate,win}.rs
│   ├── platform/{mod,autostart,clipboard,path,shell}.rs
│   └── view/{mod,diff,filter,settings_search}.rs
└── tests/
    ├── aria2_lifecycle.rs             # 真實 aria2c 啟動、RPC 與優雅退出整合測試
    ├── config_watch_e2e.rs            # 外部修改監聽防抖 E2E 測試
    ├── controller_e2e.rs              # 控制器端對端生命週期測試
    ├── i18n_coverage.rs               # 繁中 100% 覆蓋、無孤兒 msgid、佔位符一致與台灣術語檢查
    └── schema_consistency.rs          # UI_SETTINGS、settings_search::INDEX 與列舉預設索引跨模組一致性測試
```

---

## 3. 執行緒、資源節能與硬體友善策略

### 3.1 執行緒與有界事件流
- **主執行緒（Slint 事件迴圈）**：負責 UI 渲染、互動與原生 Windows 整合（`WindowHost`、`win_shell`）。
- **後台執行緒（Tokio `current_thread` runtime）**：單一 `controller` actor 持有全部後端狀態，零跨執行緒鎖競爭；長耗時網路作業（更新、Tracker）以非阻塞子任務執行並透過 `internal_gids` 與使用者清單隔離。
- **全面有界通道**：UI → Controller 命令通道上限 **256**、背景子任務回報通道上限 **16**、檔案監聽原始／防抖通道上限 **32 / 4**（滿載自動合併重複信號）；主迴圈 `tokio::select!` 所有非必要分支（`poll_sleep`、`prefs_sleep`、`bg_rx`、`conf_rx`）均具條件守衛，零忙等。

### 3.2 記憶體、渲染與硬體保護
- **Software 優先 ＋ FemtoVG 備援**：未指定 `SLINT_BACKEND` 時優先選擇 Slint 內建 **Software 髒區域局部渲染器**，免載入 ~60–100 MB GPU OpenGL ICD 驅動，前景記憶體穩定於 **~6–10 MB**（可透過 `SLINT_BACKEND=winit-femtovg` 手動切換 OpenGL）。
- **托盤銷毀與最小化感知**：
  - 關閉視窗縮至系統托盤時，`WindowHost` 50ms 後銷毀 `MainWindow`、釋放畫面緩衝與 UI 快取並回收工作集，背景常駐低至 **< 1 MB**；喚醒時自 `SharedUiState` 瞬時重建還原。
  - 視窗最小化時透過原生 `WM_SIZE` 通知 controller 切為隱藏模式，釋放可重建快取並回收工作集。
- **智慧降頻與快照去重**：以單次 `system.multicall` 輪詢——前景活動 **1s**、前景閒置 **4s**、隱藏／最小化活動 **2s**、隱藏／最小化閒置 **15s**；畫面閒置快照未變動時略過重複 UI 派發，隱藏模式直接跳過快照配置，僅在速度或活動數變化時更新托盤提示。
- **護 SSD 寫盤紀律**：`ui.ini` 採內容差異比對（無變更跳過寫盤與 `fsync`）＋控制器層 **500ms 防抖合併**（退出時強制落盤）；`aria2.conf` 採原子寫入與自寫入抑制。
- **零空轉剪貼簿監聽**：未啟用背景剪貼簿監聽時完全停用定時器（0 喚醒）；啟用後以 Win32 `GetClipboardSequenceNumber` O(1) 零鎖定快檢，前景 **1.2s**、背景／最小化自動降頻至 **2.5s**。

---

## 4. 無損配置引擎與安全硬化

- **無損雙向 `aria2.conf` 同步**：`ConfDocument` 以原始行陣列保留註釋、空行、縮排、未知鍵、CRLF/LF 與 UTF-8 BOM；外部編輯經父目錄監聽與 400ms 防抖後 diff，可熱更新鍵即時推送 `aria2.changeGlobalOption`，需重啟鍵標示「需重啟後端」，語法或數值錯誤保留上次有效狀態並回報精確行號。
- **靜態防線**：`Cargo.toml` 強制 `unsafe_code = "deny"`、`clippy::pedantic = "warn"`、`unwrap_used`/`expect_used`/`panic`/`todo`/`unimplemented`/`let_underscore_must_use = "deny"`；`clippy.toml` 限制 `cognitive_complexity <= 15`、`too_many_lines <= 60`。
- **RPC 與傳輸層安全**：`HttpTransport` 嚴格綁定 `127.0.0.1`、強制標頭／chunk／回應大小上限（64 MiB）且非冪等請求禁止 EOF 重播；未設定 `rpc-secret` 時以 OS CSPRNG 產生 64 字元密鑰，已有設定時不經 CLI 傳遞；啟用 `rpc-listen-all` 或 `rpc-allow-origin-all` 前自動確保具備 >= 16 字元強密鑰（不足則自動生成 24 字元密鑰）。
- **自更新與本機刪除安全**：自更新限定 `github.com/D9521/FluxDL` 與 GitHub Releases CDN，校驗檔案大小、SHA-256、ZIP Zip-Slip／symlink 安全與 PE 檔頭，採 `.new`/`.bak` 原子替換；本機刪除鎖定下載根目錄、防 `..` 與惡意 `bt_name` 穿越、遇到 symlink 僅解除連結本身。
- **三道防孤兒機制**：優雅退出依序執行 `saveSession` → `shutdown` → `forceShutdown` → `kill`（異常退出補齊最多 2s 有界等待落盤），並搭配 `--stop-with-process` 與 Windows Job Object (`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`)。
