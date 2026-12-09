# Phase 1：環境探測與架構設計方案

> 專案暫定名：**FluxDL**（aria2 + Rust + Slint 輕量下載管理器，可於確認時更名）

## 1. 環境探測結果

| 項目 | 狀態 | 說明 |
|---|---|---|
| OS | Windows 10 22H2 (19045) x64 | — |
| `rustc` / `cargo` / `rustup` | ❌ **未安裝** | PATH、`~/.cargo/bin`、scoop 均無 |
| MSVC Build Tools (`link.exe` / `vswhere`) | ❌ **未安裝** | `x86_64-pc-windows-msvc` 目標必需 |
| `aria2c` | ✅ 1.37.0 | `D:\software\scoop\shims\aria2c.exe`（scoop shim） |
| 套件管理器 | ✅ scoop、winget | 可用於安裝工具鏈 |
| Git | ✅ scoop | — |

> [!IMPORTANT]
> **進入 Phase 2 前必須先安裝 Rust 工具鏈**，需要您選擇方案（見文末「待確認事項」）。
> 版本號（Rust stable、Slint 1.x 最新版）將在安裝後以 `cargo search` / `cargo add` 實際鎖定，不憑記憶硬寫。Edition 採用 **2024**。

---

## 2. 專案目錄結構

```text
fluxdl/
├── Cargo.toml
├── build.rs                     # slint-build 編譯 ui/app.slint（+ Windows 圖示資源）
├── assets/                      # icons (*.svg)、app.ico
├── ui/
│   ├── app.slint                # MainWindow：佈局組裝、對 Rust 暴露的 properties/callbacks
│   ├── theme.slint              # ★ Design Tokens（global Theme：色彩/間距/圓角/字體，light/dark）
│   ├── components/
│   │   ├── controls.slint       # Button / IconButton / TextField / NumberField / Segmented / Toggle
│   │   ├── sidebar.slint        # 左側導航（下載中 / 已完成 / 設置）
│   │   ├── toolbar.slint        # 頂部：新建任務、全部暫停/開始
│   │   ├── task_row.slint       # 任務列：檔名、進度條、大小、速度、ETA、操作
│   │   ├── status_bar.slint     # 底部：↓/↑ 總速度、aria2 連線狀態
│   │   ├── new_task_dialog.slint# URL / Magnet / .torrent
│   │   └── confirm_dialog.slint # 刪除確認（☐ 同時刪除本地檔案）
│   └── pages/
│       ├── downloads.slint
│       ├── completed.slint
│       └── settings.slint       # 白名單設置 + 進階入口 + 同步狀態徽章
└── src/
    ├── main.rs                  # 啟動引導：資料目錄、Runtime 執行緒、Slint 事件迴圈、接線
    ├── app/
    │   ├── mod.rs
    │   ├── command.rs           # UI → 後台 的命令枚舉 (AddUri, Pause, SetOption, Reload, Restart, Shutdown…)
    │   ├── controller.rs        # 後台 actor 主迴圈（tokio select!：命令 / 輪詢 tick / 檔案事件）
    │   └── poller.rs            # 智慧輪詢（1s / 3~5s 自適應）+ 差量更新
    ├── config_sync/             # ★ 無損雙向同步引擎（純邏輯，可完整單元測試）
    │   ├── mod.rs               # ConfigSync 門面：load / set / unset / reload / diff
    │   ├── document.rs          # 行級無損解析器 + 修補器 (ConfDocument)
    │   ├── atomic.rs            # 原子寫入（tmp → fsync → rename，含 Windows 共享衝突重試）
    │   ├── watcher.rs           # notify 監聽父目錄 + debounce + 自寫入抑制（內容雜湊）
    │   ├── schema.rs            # UI 白名單鍵、值校驗、可熱更新/需重啟 分類表
    │   └── template.rs          # 首次啟動預設 aria2.conf 模板
    ├── rpc_client/
    │   ├── mod.rs               # Aria2Rpc：call / multicall，自動注入 token:secret
    │   ├── transport.rs         # 極簡 HTTP/1.1 keep-alive 客戶端（tokio TcpStream，僅 127.0.0.1）
    │   ├── methods.rs           # addUri/addTorrent/pause/unpause/remove/tellActive/… /changeGlobalOption
    │   └── types.rs             # DownloadStatus、GlobalStat、RpcError（serde）
    ├── process_manager/
    │   ├── mod.rs               # Aria2Process：spawn / health-check / graceful shutdown / restart
    │   ├── locate.rs            # 尋找 aria2c：程式同級目錄 → PATH
    │   └── win.rs               # CREATE_NO_WINDOW、Job Object (KILL_ON_JOB_CLOSE)
    ├── ui/
    │   ├── mod.rs               # Slint ↔ Rust 橋接：Weak + invoke_from_event_loop
    │   ├── model.rs             # 任務 VecModel 以 gid 為鍵的差量更新
    │   └── format.rs            # 位元組/速度/ETA 格式化（有單元測試）
    └── platform.rs              # 開啟資料夾 (explorer /select)、以預設編輯器開啟 conf
```

**解耦原則**：`config_sync`、`rpc_client`、`process_manager` 三者**互不依賴且完全不引用 Slint**，由 `app::controller` 編排；`ui` 只負責資料轉換與回傳。核心模組因此可以脫離 UI 做單元測試。

---

## 3. 執行緒與資料流模型

```mermaid
flowchart LR
    subgraph Main["主執行緒 (Slint 事件迴圈)"]
        UI["MainWindow (.slint)"]
    end
    subgraph BG["後台執行緒 (tokio current_thread runtime)"]
        CTRL["controller (select! 迴圈)"]
        POLL["poller tick 1s / 4s"]
        RPC["rpc_client"]
        CS["config_sync"]
        PM["process_manager"]
    end
    W["notify 監聽執行緒"] -- "原始事件 → debounce 400ms" --> CTRL
    UI -- "mpsc Command" --> CTRL
    CTRL -- "slint::Weak + invoke_from_event_loop" --> UI
    POLL --> CTRL
    CTRL --> RPC -- "HTTP JSON-RPC 127.0.0.1" --> A["aria2c 子進程"]
    CTRL --> CS -- "原子寫入" --> F[("aria2.conf")]
    CTRL --> PM -- "spawn / shutdown" --> A
```

- 使用 **`current_thread` runtime 跑在單一後台執行緒**，而不是多執行緒 runtime：工作負載以 I/O 為主且量很小，這樣執行緒更少、記憶體更低，也不需要 `rt-multi-thread`。
- 後台採**單一 actor** 持有全部可變狀態（配置文件、RPC 連線、進程句柄），不需要 `Mutex`，從根本上避免競態。
- **智慧輪詢**：用一次 `system.multicall` 打包 `getGlobalStat` + `tellActive` + `tellWaiting` + `tellStopped`，並以 `keys` 參數只拉需要的欄位。`numActive > 0` 時每 1s 一次，否則每 4s 一次；有使用者操作時立即觸發一次刷新。UI 端以 gid 為鍵做差量 `set_row_data`，避免整表重建。

---

## 4. 依賴清單與選型理由

| Crate | Features | 用途 / 理由 |
|---|---|---|
| `slint` | `default-features = false`，`std`、`compat-1-2`、`backend-winit`、`renderer-femtovg`、`renderer-software` | UI。**刻意關閉** Qt backend、Skia、accessibility（AccessKit）以縮減體積 |
| `slint-build` *(build-dep)* | — | 編譯 `.slint`，style 設為 `fluent`（僅用於 ScrollView/ListView 等基礎元件，外觀由自訂元件主導） |
| `tokio` | `rt`、`time`、`sync`、`net`、`io-util`、`macros` | **不使用 `full`**，也不用 `rt-multi-thread`；子進程等待交給 std 處理 |
| `serde` / `serde_json` | `derive` | JSON-RPC 編解碼 |
| `notify` | 預設精簡（Windows 走 `ReadDirectoryChangesW`） | 監聽 `aria2.conf`。**debounce 自己用 tokio timer 實作**（約 30 行），省掉 `notify-debouncer-*` |
| `rfd` | 無 GTK/portal（Windows 原生 COM 對話框） | 資料夾選擇、`.torrent` 檔案選擇 |
| `base64` | — | `aria2.addTorrent` 需要 base64 編碼種子內容 |
| `getrandom` | — | 用 OS CSPRNG 產生 `rpc-secret` token（32 bytes → hex） |
| `dirs` | — | 定位 `%APPDATA%`、使用者「下載」資料夾 |
| `windows-sys` | `Win32_System_JobObjects`、`Win32_System_Threading`、`Win32_UI_Shell` | Job Object 防孤兒、`ShellExecuteW`。tokio/notify 已間接引入，幾乎不增加體積 |
| `tempfile` *(dev-dep)* | — | 單元測試的臨時目錄 |

**刻意排除的依賴**：

| 排除項 | 原因 |
|---|---|
| `reqwest` / `hyper` | 啟用後會拉進 hyper、tower、h2、TLS，約增加 1–2 MB。aria2 RPC 只在 127.0.0.1 上走明文 HTTP/1.1，所以改用約 150 行的極簡 keep-alive 客戶端（`Content-Length` 解析、逾時、斷線自動重連） |
| `tokio-tungstenite`（WebSocket） | 本設計以輪詢為主，用不到 WS 推送；改走 HTTP 可省掉 sha1、rand、tungstenite |
| `anyhow` / `log` / `env_logger` / `toml` | 用不到。UI 偏好（主題）存在 `ui.ini`，**直接重用同一個行級解析器** |

### 4.1 Slint Renderer 選型：**主 FemtoVG（OpenGL）＋ 備援 Software**

| Renderer | 體積（估） | 視覺/效能 | 結論 |
|---|---|---|---|
| **FemtoVG** | 小（純 Rust + glutin/WGL） | GPU 加速、抗鋸齒佳；hover/主題切換動畫流暢；閒置時 CPU 接近 0 | ✅ **主渲染器** |
| Software | 最小 | 純 CPU，免驅動；但高 DPI 大視窗重繪動畫時 CPU 開銷較高 | ✅ **備援**（大約 +200–400 KB） |
| Skia | 很大（+數 MB，需要 C++ 預編譯庫，編譯慢） | 效果最強（blur 等） | ❌ 違背輕量原則 |
| Qt backend | 需要 Qt 執行環境 | — | ❌ |

**理由**：FemtoVG 在「動畫平滑度」和「體積」之間最平衡。它的風險是部分 VM、RDP 或驅動異常的機器缺少 OpenGL 2.0。所以啟動時用 `slint::BackendSelector` 先嘗試 `femtovg`，失敗再自動退回 `software`，也支援透過 `SLINT_BACKEND` 環境變數強制指定。

**Release 預估單檔體積**：約 **5–7 MB**（opt-level `"z"`、`lto = "fat"`、`codegen-units = 1`、`strip = true`、`panic = "abort"`）。Phase 4 會實測並回報，並對比 `"s"` 與 `"z"` 的結果，取體積與流暢度較佳者。字體使用系統字體（Segoe UI / Microsoft JhengHei UI），**不內嵌 CJK 字型**，避免增加 10 MB 以上。

```toml
[profile.release]
opt-level = "z"        # Phase 4 實測與 "s" 對比後定案
lto = "fat"
codegen-units = 1
strip = true
panic = "abort"        # 去除 unwind 表，進一步減少體積
```

---

## 5. 無損配置引擎設計要點（Phase 2 核心）

- **資料模型**：`ConfDocument` 保存**原始行陣列**，並記錄換行風格（CRLF/LF）、UTF-8 BOM、檔尾是否有換行。每一行分類為 `Blank`、`Comment`、`Entry{key, value, 原始前後空白}` 或 `Invalid{lineno}`，**原文永遠以原始字串存放**，序列化時逐行原樣輸出。
- **`set(key, value)`**：
  1. 有生效的同名鍵 → 修補**最後一個**（與 aria2「後者覆蓋前者」語義一致），只替換值的區段，保留原有縮排與 `=` 兩側空白。
  2. 否則找到被註釋的 `# key=...` → 去掉註釋並更新值。
  3. 否則追加到檔尾的 `# ---- Managed by FluxDL ----` 區塊（只建立一次）。
- **`unset(key)`**：在行首加 `#` 註釋掉（例如清空代理），不刪除行。
- **原子寫入**：在同一目錄寫 `aria2.conf.<pid>.tmp` → `sync_all` → `rename` 覆蓋（Windows 上為 `MoveFileExW` REPLACE_EXISTING）。如果編輯器暫時鎖住檔案，以指數退避重試 5 次。
- **防循環**：不依賴時間窗口鎖，而是在每次程式寫入或成功套用後記錄 **內容雜湊（last-known hash）**。監聽觸發並經 400ms debounce 後重新讀檔，雜湊相同就直接忽略。這種方式不受時序影響，能 100% 防止死循環。監聽對象是**父目錄**再過濾檔名，因為 VS Code、Notepad++ 等編輯器常以「寫臨時檔 + rename」方式保存，只監聽單一檔案會遺失 inode 而失效。
- **外部變更套用**：新舊 map 做 diff。可熱更新的鍵 → 推送 `changeGlobalOption`；需要重啟的鍵（`rpc-listen-port`、`rpc-secret`、`enable-rpc`、`input-file`、`save-session` …）→ 狀態徽章顯示「需重啟後端」並提供一鍵重啟。被刪除的白名單鍵 → 以內建的 aria2 預設值表回推。
- **容錯**：遇到無 `=`、空鍵等語法錯誤，或白名單值不合法（如 `split=abc`）時，**不推送、保留上次有效狀態**，UI 顯示「第 N 行：…」的溫和提示並提供「開啟 aria2.conf」按鈕。
- **同步狀態徽章**：`✓ 已同步`／`同步中…`／`⚠ 需重啟後端 (keys…)`／`✕ 配置錯誤 (第 N 行)`／`後端離線`。

**計畫的單元測試**（Phase 2）：保留註釋與空行、保留未知進階參數、CRLF/BOM 往返不變（round-trip byte-identical）、修補最後一個重複鍵、取消註釋並改值、追加缺失鍵（只建一次 managed 區塊）、unset 改為註釋、原子寫入（中途失敗時原檔不變、不殘留 tmp）、錯誤格式回報行號、值校驗、diff 熱更新/需重啟分類、自寫入雜湊抑制、debounce 合併多事件。

---

## 6. `aria2c` 進程生命週期

1. **定位**：程式同級目錄的 `aria2c.exe` → 系統 PATH（已測到 scoop shim）。都找不到時，UI 顯示引導訊息，不會崩潰。
2. **預檢**：若 conf 語法錯誤，先在 UI 提示，不盲目啟動。若埠被占用（例如使用者另外開著 aria2），自動挑一個空閒埠並以 CLI 參數覆蓋，同時給出提示。
3. **啟動參數**：`--conf-path=<conf> --enable-rpc=true --rpc-listen-port=<port> --rpc-secret=<token> --stop-with-process=<本程式PID>`。
   - `rpc-secret`：conf 有設定就沿用；沒有就**每次啟動產生臨時隨機 token，只經 CLI 傳入、不寫回檔案**（更安全，也不改動使用者檔案）。
   - Windows：`creation_flags(CREATE_NO_WINDOW = 0x08000000)`。
4. **防孤兒三道保險**：① 正常退出走 RPC `aria2.shutdown`；② aria2 原生的 `--stop-with-process`，主程式崩潰時 aria2 自行退出；③ **Windows Job Object `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`**，主程式被強殺時由作業系統回收子進程。
5. **健康檢查**：`aria2.getVersion` 以 100ms → 1.6s 指數退避重試，總上限約 10s。期間同時偵測子進程是否已提早退出，若已退出就擷取 stderr 顯示給使用者（例如 conf 裡有 aria2 不認識的選項）。
6. **優雅退出**：攔截視窗關閉 → 先隱藏視窗（使用者體感上立即關閉）→ `aria2.shutdown`（觸發 save-session）→ 等待 3s → `aria2.forceShutdown` → 再等 2s → `kill()` → 結束事件迴圈。
7. **一鍵重啟後端**：同上流程優雅關閉後重新 spawn，並重建 RPC 連線。

---

## 7. 首次啟動：預設 `aria2.conf` 與 `aria2.session` 策略

- **資料目錄**：預設為 `%APPDATA%\FluxDL\`。若 exe 同級目錄存在 `portable` 標記檔，則改用 `<exe目錄>\data\`（綠色版模式）。
- **安全生成**：
  - `aria2.conf` 以 `OpenOptions::create_new(true)`（O_EXCL 語義）寫入，**檔案已存在就絕不覆寫**，避免競態下覆蓋使用者的檔案。
  - `aria2.session` 不存在時建立空檔（aria2 在 `input-file` 指向不存在的檔案時會報錯）。
- **模板內容**（帶分區註釋、繁中說明）：
  - **【基本】** UI 白名單鍵以未註釋形式寫入預設值：`dir=<使用者下載資料夾>`、`max-concurrent-downloads=5`、`max-connection-per-server=16`、`split=16`、`max-overall-download-limit=0`、`max-overall-upload-limit=0`、`seed-ratio=1.0`、`# all-proxy=`。
  - **【RPC】** `enable-rpc=true`、`rpc-listen-port=6800`、`# rpc-secret=`（預設由程式動態產生）。
  - **【Session】** `input-file=<abs>`、`save-session=<abs>`、`save-session-interval=30`、`continue=true`。
  - **【BT】** 常用但不放進 UI 的參數，例如 `bt-max-peers`、`listen-port`、`enable-dht`、`bt-tracker`（註釋示範）。
  - **【進階示範】** 以註釋列出常用的進階參數與說明，引導進階使用者自行編輯。
- **UI 偏好**（主題 跟隨系統/淺色/深色）存在 `ui.ini`，和 `aria2.conf` 分開，**不會污染** aria2 配置。

---

## 8. UI 設計方向（Phase 3 預覽）

- 參考 Linear 與 macOS 系統設定：左側 200px 導航，選中項為柔和的高亮底色；主內容區留白充足；只有一個強調色（藍紫）；圓角 6–8px；1px 低對比分隔線；任務列 hover 才顯示操作按鈕，降低視覺噪音。
- `theme.slint` 以 `global Theme` 集中定義色彩（bg / surface / border / text-primary/secondary / accent / success / warning / danger）、間距（4/8/12/16/24）、圓角與字級。主題模式由 `Palette.color-scheme` 跟隨系統，也可手動覆寫。

---

## 9. 已確認決策（2026-12-09）

| 項目 | 決定 |
|---|---|
| 工具鏈 | 方案 A：rustup stable MSVC（已安裝 rustc/cargo **1.100.1**）＋ VS 2022 Build Tools (VCTools) |
| 專案路徑 | `D:\workplace\AI-project\Aria2-software` |
| 名稱 | FluxDL（crate 名 `fluxdl`） |
| 語言 | 預設**繁體中文**，內建**英文**切換 |
| 工作模式 | Claude Opus 5.5 規劃、拆分任務、審查；Gemini 4 Neon（`pro` 子代理）撰寫代碼 |

### 9.1 i18n 方案

- `.slint` 原文字串使用英文並以 `@tr("...")` 標記；繁中翻譯放在 `ui/translations/zh_TW/LC_MESSAGES/fluxdl.po`。
- `slint-build` 開啟 **bundled translations**，翻譯直接編譯進執行檔，不需要外部檔案。
- 執行期透過 `slint::select_bundled_translation("zh_TW" | "en")` 切換語言；預設為 `zh_TW`，使用者的選擇保存在 `ui.ini` 的 `language=`。
- Rust 端**不產生面向使用者的字串**，只傳狀態列舉與參數（例如 `SyncState::ConfError { line }`），由 Slint 端用 `@tr` 組出文字，確保兩種語言一致。

### 9.2 文件約定

所有專案文件放在 `docs/` 目錄：`ARCHITECTURE.md`（本檔）、`TASKS.md`（各階段任務與進度）、`CODING_GUIDE.md`（交給實作代理的編碼規範）、`ACCEPTANCE.md`（Phase 4 驗收清單）。
