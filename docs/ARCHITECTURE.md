# FluxDL 架構設計文件

> **FluxDL**：基於 **aria2**（後端）+ **Rust**（Edition 2024）+ **Slint 1.19**（原生前端）打造的極致輕量、現代極簡桌面下載管理器。

---

## 1. 專案目錄結構

```text
FluxDL/
├── Cargo.toml                         # 套件中繼資料、依賴、release profile、[lints] 靜態硬化規則
├── clippy.toml                        # Clippy 閾值（cognitive-complexity <= 15、too-many-lines <= 60）
├── build.rs                           # slint-build 編譯 ui/app.slint + Windows 圖示/版本資源（release 缺 rc.exe 阻斷）
├── LICENSE                            # GNU GPL-3.0-only 完整條文
├── .github/workflows/ci.yml           # Windows CI（fmt --check / clippy -D warnings / cargo test）
├── scripts/package-release.ps1        # Release 建置、壓縮打包與 SHA256SUMS 產生腳本
├── assets/
│   ├── app.ico / app-icon.png         # 應用程式圖示
│   └── fluxdl.rc                      # Windows ICON + VS_VERSION_INFO 資源腳本
├── ui/
│   ├── app.slint                      # MainWindow：佈局組裝、全域快捷鍵、grouped 設定屬性與 callbacks
│   ├── theme.slint                    # Design Tokens（global Theme）、資料結構體與設定分組結構體
│   ├── icons/                         # 向量 SVG 圖示
│   ├── translations/zh_TW/LC_MESSAGES/
│   │   └── fluxdl.po                  # 內嵌繁體中文（台灣術語）翻譯，受 i18n 覆蓋率測試鎖定
│   ├── components/
│   │   ├── controls.slint             # FluxButton / FluxIconButton(含 Tooltip) / FluxTextField / FluxNumberStepper / FluxCheckbox / FluxSwitch / FluxSegmented（均具 FocusScope + A11y）
│   │   ├── sidebar.slint              # 左側導航欄（下載中 / 已完成 / 設定 + 主題切換）
│   │   ├── toolbar.slint              # 頂部工具列（分頁獨立搜尋、批次操作、窄寬度自適應）
│   │   ├── status_bar.slint           # 底部狀態列（↓/↑ 快捷限速觸發器、活動數、aria2 連線狀態）
│   │   ├── throttle_popup.slint       # 快捷限速彈窗（下載／上傳切換、預設檔位、自訂輸入即時驗證）
│   │   ├── toast.slint                # 右下角浮動提示元件（NoticeKind 本地化訊息與自動隱藏）
│   │   ├── banner.slint               # 全域橫幅（後端異常、aria2.conf 語法錯誤、GitHub 更新通知）
│   │   ├── task_row.slint             # 任務列（單選/多選、進度條、行內操作、微提示）
│   │   ├── task_context_menu.slint    # 任務右鍵選單
│   │   ├── task_detail_dialog.slint   # 任務詳情與 BT 多檔選擇性下載（全選/取消全選/反選、載入中提示、未套用關閉確認）
│   │   ├── error_detail_dialog.slint  # ErrorReason 錯誤代碼本地化對照表
│   │   ├── new_task_dialog.slint      # 新建任務（批次 URL/Magnet、.torrent、最近目錄、可摺疊進階選項）
│   │   └── confirm_dialog.slint       # 刪除／清除已完成確認對話框（支援 Enter 確認 / Esc 取消）
│   └── pages/
│       ├── downloads.slint            # 下載中頁面（狀態篩選膠囊、多維排序、多選批次列、空結果清除篩選）
│       ├── completed.slint            # 已完成頁面（排序切換、獨立搜尋、空結果清除篩選）
│       ├── settings.slint             # 設定頁（8 大分類導航、捲動聯動、中英雙語關鍵字搜尋）
│       └── settings/
│           ├── common.slint
│           ├── downloads_speed.slint
│           ├── network_bt.slint
│           └── rpc_behavior_advanced.slint
├── src/
│   ├── lib.rs                         # 核心函式庫匯出（零 Slint 依賴，可獨立單元測試）
│   ├── main.rs                        # 單實例入口、Software 優先渲染器選擇、WindowHost 托盤按需重建
│   ├── bridge_sync.rs                 # Rust 模型 ↔ Slint 屬性/結構體映射與 Toast 轉換
│   ├── file_drop.rs                   # Windows 原生檔案拖放（WM_DROPFILES）
│   ├── logging.rs                     # 檔案輪替日誌與 panic hook
│   ├── single_instance.rs             # Named Mutex 單實例鎖與 WM_COPYDATA 參數轉交
│   ├── taskbar.rs                     # Windows 工作列進度條（COM ITaskbarList3）
│   ├── tray.rs                        # 系統托盤圖示、動態懸停提示與右鍵選單
│   ├── bridge/
│   │   ├── mod.rs                     # SharedUiState、UI 執行緒差量同步與視窗還原
│   │   ├── sink.rs                    # SlintUiSink：跨執行緒 UiEvent → Slint event loop
│   │   ├── selection.rs               # 多選、Shift 範圍選取、方向鍵導航與批次動作
│   │   └── callbacks/
│   │       ├── mod.rs                 # 模型初始化與 callback 接線入口
│   │       ├── tasks.rs               # 分頁搜尋/排序、新建任務、詳情與 BT 選檔、系統開啟檔案
│   │       ├── settings.rs            # 設定套用、bt-tracker 正規化、快捷下載/上傳限速、conf 管理
│   │       └── prefs.rs               # 桌面偏好、開機自啟、更新控制、關機取消與語言切換
│   ├── app/
│   │   ├── mod.rs
│   │   ├── command.rs                 # UI → Controller 命令列舉與 TaskOptions 驗證
│   │   ├── event.rs                   # Controller → UI 結構化事件與 Notice 列舉
│   │   ├── prefs.rs                   # ui.ini 偏好讀寫（主題、語言、最近目錄、更新模式等）
│   │   ├── delete.rs                  # 安全本地檔案刪除（路徑逃逸防護、symlink 僅刪連結本身）
│   │   ├── detail.rs                  # 任務詳情組裝與 select-file 格式化
│   │   ├── trackers.rs                # 公開 BT Trackers 清單解析與正規化
│   │   ├── temp_fetch.rs              # 透過受管 aria2c 執行內部暫存下載並追蹤 internal_gids
│   │   ├── updater_verify.rs          # ZIP 路徑穿越/symlink 檢查、SHA-256 與 PE 檔頭校驗
│   │   ├── updater/
│   │   │   ├── mod.rs                 # UpdateRuntime 狀態機、下載暫存與啟動替換協調
│   │   │   ├── github.rs              # SemVer 解析、GitHub Releases JSON 解析與可信網域白名單
│   │   │   └── script.rs              # Windows 解壓縮與分離式 PowerShell 原子替換腳本
│   │   └── controller/
│   │       ├── mod.rs                 # 單一 actor 主迴圈（tokio::select!）與命令派發
│   │       ├── lifecycle.rs           # aria2c 啟動、就緒探測、watcher 建立與優雅停機
│   │       ├── snapshot.rs            # 輪詢快照投影、CompletionTracker 與 TaskView 轉換
│   │       ├── tasks.rs               # 任務控制、重試、批次操作、詳情查詢與刪除
│   │       ├── config.rs              # 設定雙向套用、LAN/CORS 自動強密鑰生成、熱更新補送
│   │       └── background.rs          # 非阻塞背景任務（Tracker 拉取、更新檢查與暫存）
│   ├── config_sync/
│   │   ├── mod.rs                     # ConfigSync 門面：load / apply_ui_changes / reload / diff
│   │   ├── document.rs                # 行級無損解析器與修補器（保留註釋、空行、CRLF/BOM）
│   │   ├── atomic.rs                  # 原子寫入（tmp → sync_all → rename，含 Windows 鎖檔重試）
│   │   ├── watcher.rs                 # 父目錄監聽 + 400ms 防抖 + 自寫入抑制
│   │   ├── template.rs                # 首次啟動預設 aria2.conf / aria2.session 安全生成
│   │   └── schema/
│   │       ├── mod.rs                 # UI_SETTINGS 白名單與 SettingSpec 定義
│   │       ├── validators.rs          # 各型別邊界校驗（速度、大小、代理、埠範圍等）
│   │       └── hot_keys.rs            # aria2 1.37 可熱更新鍵排序二分表
│   ├── rpc_client/
│   │   ├── mod.rs                     # Aria2Rpc：單次呼叫與 system.multicall，自動注入 token
│   │   ├── transport.rs               # 僅限 127.0.0.1 的極簡 HTTP/1.1 keep-alive 傳輸層（含 chunked 與大小上限）
│   │   ├── methods.rs                 # aria2 JSON-RPC 方法封裝
│   │   └── types.rs                   # DownloadStatus、GlobalStat、Snapshot、RpcError
│   ├── process_manager/
│   │   ├── mod.rs                     # Aria2Process：spawn、有界 stderr 環形緩衝、wait_ready、shutdown
│   │   ├── locate.rs                  # 尋找 aria2c：同級目錄 → PATH（支援 Scoop .shim 解析）
│   │   └── win.rs                     # CREATE_NO_WINDOW + Windows Job Object (KILL_ON_JOB_CLOSE)
│   ├── platform/
│   │   ├── mod.rs / autostart.rs / clipboard.rs / path.rs / shell.rs
│   └── view/
│       ├── mod.rs / diff.rs / filter.rs / format.rs / settings_search.rs
└── tests/
    ├── aria2_lifecycle.rs             # 真實 aria2c 啟動、RPC 與優雅退出整合測試
    ├── config_watch_e2e.rs            # 外部修改監聽防抖 E2E 測試
    ├── controller_e2e.rs              # 控制器端對端生命週期測試
    ├── i18n_coverage.rs               # 繁中 100% 覆蓋、無孤兒 msgid、佔位符一致與台灣術語檢查
    └── schema_consistency.rs          # UI_SETTINGS、settings_search::INDEX 與列舉預設索引跨模組一致性測試
```

**解耦原則**：`config_sync`、`rpc_client`、`process_manager`、`app` 與 `view` 均位於 library crate（`src/lib.rs`）中且**完全不依賴 Slint**，可獨立執行完整單元與整合測試；UI 橋接層（`src/bridge/`、`src/bridge_sync.rs`、`src/main.rs`）僅負責資料映射與事件派發。

---

## 2. 執行緒、記憶體與渲染器策略

### 2.1 執行緒與 Actor 模型
- **主執行緒（Slint 事件迴圈）**：負責 UI 渲染、鍵盤／滑鼠互動與原生 Windows 整合（托盤、工作列進度、拖放）。
- **後台執行緒（Tokio `current_thread` runtime）**：由單一 `controller` actor 持有全部可變狀態（`ConfigSync`、`Aria2Process`、`Aria2Rpc`），避免跨執行緒鎖競爭；長耗時網路作業（更新下載、公開 Tracker 拉取）透過 `background.rs` 以非阻塞子任務執行並透過 `internal_gids` 與使用者下載清單完全隔離。
- **智慧輪詢**：以單次 `system.multicall` 取得全域狀態與任務清單；有活動任務時每 **1s**、前景閒置每 **4s**、縮至托盤閒置每 **10s**（且跳過 UI 快照分配，僅在速度或活動數變動時更新托盤提示）。

### 2.2 渲染器順序：**Software 優先 ＋ FemtoVG 備援**
- 啟動時（未設定 `SLINT_BACKEND` 環境變數時）優先選擇 Slint 內建 **Software 髒區域局部渲染器**，避免載入 ~60–100 MB 的 Windows GPU OpenGL ICD 驅動，讓前景視窗記憶體穩定維持在 **~6–10 MB**，同時相容無 GPU / RDP / 虛擬機環境。
- 若 Software 渲染器無法初始化，自動降級嘗試 **FemtoVG (OpenGL)**；進階使用者亦可透過 `SLINT_BACKEND=winit-femtovg` 主動切換。
- 關閉視窗縮小至系統托盤時，`WindowHost` 會於 50ms 後安全銷毀 `MainWindow`、釋放畫面緩衝與 UI 快取，並透過 Win32 呼叫回收工作集，背景常駐記憶體可壓低至 **< 1 MB**；喚醒時瞬時重建視窗並從 `SharedUiState` 完整還原狀態。

---

## 3. 無損配置引擎與安全硬化

### 3.1 無損雙向 `aria2.conf` 同步
- `ConfDocument` 以原始行陣列儲存每一行（保留註釋、空行、縮排、未知進階鍵、CRLF/LF 與 UTF-8 BOM）。
- UI 修改採原子寫入（臨時檔 → `sync_all` → `rename`，含 Windows 鎖檔重試），並以內容比對抑制自寫入循環。
- 外部編輯監聽父目錄並經 400ms 防抖後 diff：可熱更新鍵透過 `aria2.changeGlobalOption` 即時推送；需重啟鍵顯示「需重啟後端」徽章；語法或數值錯誤不覆蓋上次有效狀態，於頂部橫幅回報精確行號。

### 3.2 安全與工程硬化措施
- **靜態防線**：`Cargo.toml` 啟用 `unsafe_code = "deny"`、`clippy::pedantic = "warn"`、`unwrap_used`/`expect_used`/`panic`/`todo`/`unimplemented`/`let_underscore_must_use = "deny"`；`clippy.toml` 限制 `cognitive_complexity <= 15`、`too_many_lines <= 60`（僅於測試放行 `unwrap`/`expect`/`panic`）。
- **RPC 與金鑰保護**：未設定 `rpc-secret` 時以 OS CSPRNG (`getrandom`) 產生 64 字元隨機密鑰；已設定於 `aria2.conf` 時不經 CLI 參數傳遞，防止行程清單洩漏；啟用 `rpc-listen-all` 或 `rpc-allow-origin-all`（CORS）前若無強密鑰（>= 16 字元），自動產生 24 字元強密鑰。
- **傳輸層防護**：`HttpTransport` 嚴格綁定 `127.0.0.1`，強制標頭／chunk／回應大小上限（64 MiB）、拒絕衝突 `Content-Length`，並針對非冪等寫入請求停用 EOF 重播。
- **自更新與檔案刪除安全**：自更新僅信任 `github.com/D9521/FluxDL` 與 GitHub Releases CDN，驗證下載檔案大小、SHA-256、ZIP Zip-Slip／symlink 安全、解壓樹無符號連結與 PE 檔頭，並採 `.new`/`.bak` 原子替換；本地刪除嚴格限制於下載根目錄內、拒絕 `..` 與惡意 `bt_name` 路徑穿越、遇到符號連結僅解除連結本身絕不追蹤刪除外部目標。
- **三道防孤兒機制**：優雅退出依序執行 `saveSession` → `shutdown` → `forceShutdown` → `kill`，並搭配 `--stop-with-process` 與 Windows Job Object (`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`)。
