# Phase 3 規格：Slint 現代化前端與狀態綁定

> 前置條件：Phase 2 已完成（含 stale-base 修正）。
> 本階段完成標準：`cargo test` 全綠、`cargo clippy --all-targets -- -D warnings` 零警告、`cargo fmt --check` 乾淨，並且應用程式能手動啟動、完整操作。

## 0. 依賴與建置

```toml
slint = { version = "1.19", default-features = false, features = ["std", "compat-1-2", "backend-winit", "renderer-femtovg", "renderer-software"] }
rfd   = { version = "0.18", default-features = false }   # 檢查 Windows 平台上需要哪些 feature 才能使用 AsyncFileDialog；不得引入 GTK/portal
[build-dependencies]
slint-build = "1.19"
```

**刻意不開** `accessibility`、`system-tray`、`backend-qt`、Skia 系列、`image-default-formats`。圖示一律使用 SVG。如果 `slint::Window::window_handle()` 需要 `raw-window-handle-06` feature 才能給 rfd 設定 parent，可以加開這一項。
**Windows 專屬**：`windows-sys` 加開 `Win32_UI_Shell`（使用 `ShellExecuteW`）、`Win32_UI_WindowsAndMessaging`（使用 `SW_SHOWNORMAL`）。

`build.rs`：
```rust
let config = slint_build::CompilerConfiguration::new()
    .with_style("fluent".into())
    .with_bundled_translations("ui/translations");
slint_build::compile_with_config("ui/app.slint", config).unwrap();
```
（以 slint-build 1.19 的實際 API 為準：先查 `~/.cargo/registry/src/*/slint-build-1.19.*`）

`main.rs` 頂部：`#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]`。
`slint::include_modules!()` 包在 `mod ui_gen { #![allow(clippy::all)] slint::include_modules!(); }` 中，避免生成的代碼觸發 clippy 警告。

### 0.1 渲染器選擇（main.rs）
若環境變數 `SLINT_BACKEND` 未設定，先用 `slint::BackendSelector::new().renderer_name("femtovg")` 選擇 femtovg，失敗時改用 `"software"`，兩者都失敗則回傳錯誤並退出。以 1.19 的實際 API 為準。

---

## 1. 分層與模組（新增）

```
src/
├── lib.rs               # 加入 pub mod app; pub mod view; pub mod platform;
├── app/                 # 純 Rust，不依賴 slint，可測試
│   ├── mod.rs
│   ├── command.rs       # Command（UI→後台）
│   ├── event.rs         # UiEvent（後台→UI）+ 各 View 結構
│   ├── controller.rs    # 後台 actor
│   ├── prefs.rs         # ui.ini（theme / language），重用 ConfDocument 與 atomic_write
│   └── delete.rs        # 刪除本地檔案的安全邏輯
├── view/                # 純 Rust 呈現邏輯，可測試
│   ├── format.rs        # bytes / speed / eta 格式化（與語言無關）
│   └── diff.rs          # 以 gid 為鍵的列表差量計算
├── platform.rs          # open_folder / reveal_file / open_in_editor（Windows：ShellExecuteW）
├── main.rs              # bin：Slint 啟動、接線
└── bridge.rs            # bin：UiEvent → Slint 屬性/模型（VecModel 差量更新）、Slint callbacks → Command
ui/
├── app.slint
├── theme.slint
├── icons/*.svg
├── components/{controls,sidebar,toolbar,task_row,status_bar,new_task_dialog,confirm_dialog,banner}.slint
├── pages/{downloads,completed,settings}.slint
└── translations/zh_TW/LC_MESSAGES/fluxdl.po    # 檔名 domain 以 slint 的要求為準（通常為 crate 名）
```

**原則**：`app` 與 `view` 不得 `use slint`。後台透過 trait 把事件送出去：`pub trait UiSink: Send + 'static { fn emit(&self, ev: UiEvent); }`。bin 端的實作是 `slint::Weak` + `invoke_from_event_loop`；測試中用 `Mutex<Vec<UiEvent>>` 收集事件。

---

## 2. `app::command` / `app::event`

```rust
pub enum Command {
    AddUris { uris: Vec<String>, dir: Option<String> },
    AddTorrent { path: PathBuf, dir: Option<String> },
    Pause(String), Resume(String),
    Remove { gid: String, delete_files: bool },
    PauseAll, ResumeAll,
    ApplySetting { key: String, value: Option<String> },   // None = unset
    ReloadConfig,            // 強制重新讀取 conf（忽略內容比對，一律重新套用）
    RestartBackend,
    SavePrefs(UiPrefs),
    RefreshNow,
    Shutdown,                // 完成後 emit UiEvent::ShutdownComplete
}

pub enum UiEvent {
    Snapshot { stat: GlobalView, downloading: Vec<TaskView>, completed: Vec<TaskView> },
    Backend(BackendState),
    Settings(BTreeMap<&'static str, String>),
    Sync(SyncState),
    Notice(Notice),          // 一次性提示（toast）
    ShutdownComplete,
}
pub struct GlobalView { pub down_speed: String, pub up_speed: String, pub num_active: u64, pub num_waiting: u64 }
pub struct TaskView {
    pub gid: String, pub name: String, pub state: TaskState /* Active|Waiting|Paused|Error|Complete */,
    pub progress: f32, pub completed: String, pub total: String, pub speed: String, pub eta: String,
    pub kind: TaskKind /* Http|Bt|Magnet(metadata) */, pub path: String /* 第一個檔案的絕對路徑，沒有則為 dir */,
    pub dir: String, pub error_code: String,
}
pub enum BackendState { Starting, Connected { version: String }, NotFound, StartFailed { detail: String }, Disconnected, Restarting }
pub enum SyncState {
    Synced,
    Saving,
    RestartRequired(Vec<String>),
    ConfError { line: usize, kind: ConfErrorKind /* MissingEquals|EmptyKey|IndentedComment|BadValue */, key: String },
    BackendPending,          // 檔案已保存，但 RPC 推送失敗（後端離線）
}
pub enum Notice { TaskAdded, AddFailed { detail: String }, DeleteFilesFailed { count: usize }, ConfigReloaded, InvalidSetting { key: String } }
```
「下載中」頁面包含 `active`、`waiting`、`paused`、`error` 狀態的任務；「已完成」頁面包含 `complete`；`removed` 不顯示。排序：active → waiting → paused → error，各組內保持 aria2 回傳的順序。

---

## 3. `app::controller`（後台 actor）

```rust
pub struct ControllerConfig { pub data_dir: PathBuf, pub exe_dir: PathBuf, pub download_dir: PathBuf }
pub async fn run(cfg: ControllerConfig, mut rx: UnboundedReceiver<Command>, sink: impl UiSink);
```

**啟動**
1. `ensure_initialized` → `ConfigSync::load`，送出 `Settings`；若有 issues 或 bad values 則送出 `Sync(ConfError)`，否則送 `Synced`。
2. 啟動 watcher，事件經 `debounce(400ms)` 處理。
3. `find_aria2c`：找不到 → 送出 `Backend(NotFound)`，但仍進入主迴圈（設定頁、重試都可用；`RestartBackend` 會重新嘗試尋找）。
4. port 取 `ConfigSync::get("rpc-listen-port")`，預設 6800，再經 `pick_port` 確認；secret 使用 conf 的 `rpc-secret`，沒有則 `generate_secret()`。接著 spawn → `wait_ready(10s)` → 送出 `Connected` 或 `StartFailed`（附 stderr 尾段）。

**主迴圈**：`tokio::select!` 同時等待三件事：命令、輪詢計時器、conf 防抖事件。
- **輪詢**：`poll_snapshot` → 轉換為 View → 送出 `Snapshot`。下一次輪詢間隔由 `next_poll_interval(num_active)` 決定：大於 0 時為 1s，否則 4s。這是純函數，需要測試。任何改動任務的命令執行後都立即輪詢一次。
- 連續 2 次 RPC 失敗且 `try_wait` 顯示進程已退出 → 送出 `Backend(Disconnected)`，停止輪詢，直到使用者觸發 `RestartBackend`。
- **ApplySetting**：`apply_ui_changes` → 有 hot 項目時呼叫 `change_global_option` → 依結果送出 `Settings` 與 `Sync`（Synced / RestartRequired（累積集合）/ BackendPending）。驗證失敗時送出 `Notice::InvalidSetting`，並送出當前 `Settings` 讓 UI 回滾顯示值。
- **conf 事件**：`on_file_changed`
  - `Ignored`：不做任何事。
  - `Applied`：推送 hot 項目，restart_required 併入累積集合，送出 `Settings` 與 `Sync`。
  - `Invalid`：送出 `Sync(ConfError{第一個問題})`，保持現有設定不變。
- **ReloadConfig**：重新 `load` 並與先前的 last_valid 做 diff；diff 用的函數若是私有的，可在 `ConfigSync` 增加 `reload_force()`。結束後送出 `Notice::ConfigReloaded`。
- **RestartBackend**：送出 `Restarting` → `shutdown` → 重新讀取 port 與 secret → spawn → wait_ready；完成後清空 restart_required 累積集合。
- **Remove**
  - 先 `tell_status` 取得 files 與 dir；
  - 狀態為 active/waiting/paused 時呼叫 `force_remove`，等待狀態變為 removed（輪詢 tellStatus，最長 3s），然後 `remove_download_result`；
  - 狀態為 complete/error 時直接 `remove_download_result`；
  - `delete_files == true` 時呼叫 `app::delete::delete_task_files(dir, files)`。
- **Shutdown**：停止 watcher → `process.shutdown()` → 送出 `ShutdownComplete` → 結束 `run`。

### 3.1 `app::delete`（安全刪除，必須有測試）
```rust
pub fn delete_task_files(dir: &Path, files: &[PathBuf]) -> DeleteReport { deleted: usize, failed: usize }
```
- 只刪除 `canonicalize` 後**位於 dir 之內**的路徑（防止路徑穿越）；不存在的檔案略過，不算失敗。
- 同時刪除 `<file>.aria2` 控制檔；BT 多檔案任務另刪除 `<dir>/<torrent name>.aria2`（若存在）。
- 由內往外刪除變空的子目錄，**最多到 dir 為止，絕不刪除 dir 本身**。
- 測試：一般刪除；位於 dir 外的路徑會被拒絕；`..` 穿越會被拒絕；控制檔被一併刪除；空目錄被清理且 dir 本身保留。

### 3.2 `app::prefs`
`UiPrefs { theme: ThemeMode /* System|Light|Dark */, language: Lang /* ZhTw|En */ }`，對應 `ui.ini` 的 `theme=system|light|dark`、`language=zh_TW|en`。讀檔失敗或值不合法時使用預設值（System、ZhTw）。寫入走 `ConfDocument` + `atomic_write`（無損）。需要 round-trip 測試。

---

## 4. `view`
- `format_bytes(u64) -> String`：`0 B`、`512 B`、`1.5 KB`、`12.3 MB`、`1.21 GB`（1024 進位，有效數字約 3 位）。
- `format_speed(u64) -> String`：`format_bytes` 加上 `/s`；值為 0 時回傳空字串（UI 不顯示）。
- `format_eta(remaining: u64, speed: u64) -> String`：speed 為 0 時回傳空字串；格式為 `m:ss` 或 `h:mm:ss`；超過 99 小時回傳 `∞`。
- `diff::plan(old: &[String] /*gids*/, new: &[TaskView]) -> DiffPlan { Rebuild | Patch(Vec<usize> /*需要 set_row_data 的索引*/) }`：gid 序列相同時回傳 Patch（只列出 View 有變動的列；需要舊資料時 API 可調整為傳入舊 View），否則回傳 Rebuild。需要測試。

---

## 5. `platform`
- `reveal_in_folder(path)`：檔案存在時執行 `explorer.exe /select,"<path>"`，否則開啟其父目錄或 dir。
- `open_in_editor(conf)`：呼叫 `ShellExecuteW(open)`；回傳值 ≤ 32 時（例如 SE_ERR_NOASSOC=31）改用 `notepad.exe <conf>`。
- `open_path(path)`：以 ShellExecuteW open 開啟。
- 非 Windows 平台用 `xdg-open` / `open` 的簡化版本。
- 所有子進程（explorer、notepad）都不需要 CREATE_NO_WINDOW。

---

## 6. 執行緒與接線（main.rs / bridge.rs）
1. 讀取 prefs（同步執行，檔案很小）→ `select_bundled_translation(lang)` → 建立 `MainWindow`，套用 theme。
2. 用 `std::thread::Builder` 建立名為 `fluxdl-backend` 的執行緒，在其中建立 `tokio::runtime::Builder::new_current_thread().enable_all()`，並 `block_on(controller::run(...))`。
3. UI callbacks 只透過 `UnboundedSender<Command>` 送出命令，**絕不在 UI 執行緒做 I/O**。例外：rfd 對話框使用 `slint::spawn_local(async { AsyncFileDialog... .await })`，以及 platform 的 open 類呼叫（本身不阻塞）。
4. `on_close_requested`：送出 `Command::Shutdown` → `window.hide()` → 回傳 `KeepWindowShown`。主程式用 `slint::run_event_loop_until_quit()`，而不是 `window.run()`；收到 `ShutdownComplete` 時呼叫 `slint::quit_event_loop()`。保險機制：送出 Shutdown 後啟動 8s 的 `slint::Timer`，逾時就直接 quit（Job Object 會回收 aria2c）。
5. **模型**：`downloading` 與 `completed` 各用一個 `Rc<VecModel<TaskRow>>`，依 `diff::plan` 結果做 `set_row_data` 或 `set_vec`，避免整表閃爍、保留捲動位置。
6. **設定驗證**：Slint 宣告 `pure callback validate-setting(string, string) -> bool`，Rust 端以 `schema::validate` 同步實作，供 UI 即時顯示錯誤。

---

## 7. UI 設計（Linear / macOS 系統設定風格）

### 7.1 `theme.slint` — Design Tokens（集中管理）
```slint
export enum ThemeMode { system, light, dark }
export global Theme {
    in-out property <ThemeMode> mode: ThemeMode.system;
    out property <bool> dark: mode == ThemeMode.dark || (mode == ThemeMode.system && Palette.color-scheme == ColorScheme.dark);
    // colors: dark ? <dark> : <light>
    out property <color> bg;           // light #FBFBFC  dark #0F0F11
    out property <color> sidebar;      // #F4F4F6 / #151518
    out property <color> surface;      // #FFFFFF / #1A1A1E
    out property <color> surface-hover;// #F2F2F5 / #222227
    out property <color> border;       // #E6E6EA / #2A2A30
    out property <color> text;         // #1B1B1F / #EDEDEF
    out property <color> text-2;       // #6B6B76 / #A0A0AB
    out property <color> text-3;       // #9A9AA5 / #6E6E78
    out property <color> accent;       // #5E6AD2 / #6E79E8
    out property <color> accent-hover; // #4F5BC4 / #808AF0
    out property <color> accent-soft;  // accent 12% alpha
    out property <color> success;      // #26A269 / #3FB27F
    out property <color> warning;      // #D68A00 / #F0A020
    out property <color> danger;       // #E5484D / #F2555A
    // spacing / radius / type
    out property <length> sp-1: 4px; sp-2: 8px; sp-3: 12px; sp-4: 16px; sp-5: 24px; sp-6: 32px;
    out property <length> radius-sm: 6px; radius-md: 8px; radius-lg: 10px;
    out property <length> fs-xs: 11px; fs-sm: 12px; fs-md: 13px; fs-lg: 15px; fs-xl: 20px;
    out property <duration> anim: 120ms;
}
```
- 手動切換主題時，同時設定 `Palette.color-scheme`（light/dark），讓 std-widgets 的捲軸配色一致；選擇「跟隨系統」時設回 `ColorScheme.unknown`。若 `Palette.color-scheme` 被寫入後無法再讀到系統值，就在 Rust 端於啟動時記錄初始的系統主題（或用 winit 的 theme 事件）——以 1.19 的實際行為為準，可以自行調整，但效果必須是「跟隨系統 + 手動覆寫」。
- **所有元件只能引用 Theme.\***，禁止寫死顏色。

### 7.2 佈局
- `MainWindow`：title 為 "FluxDL"；`preferred-width: 1040px`、`preferred-height: 680px`；`min-width: 820px`、`min-height: 540px`；背景為 `Theme.bg`。
- **左側 Sidebar**（寬 200px，背景 `Theme.sidebar`，右側 1px border）：
  - 頂部顯示 App 名稱與小圖示；
  - 導航項目：下載中（右側顯示數量徽章）、已完成、設置。高度 32px，圓角 6px，選中項背景為 `accent-soft`、文字為 accent，hover 時背景為 `surface-hover`；
  - 底部：主題快速切換的圖示按鈕（可選）。
- **頂部 Toolbar**（高 52px，底部 1px border）：左側為頁面標題（fs-xl，semibold）；右側為主按鈕「＋ 新建任務」以及次按鈕「全部開始」「全部暫停」（只在下載頁顯示）。
- **主內容區**：`ListView` 加上 TaskRow，左右 padding 16px。
- **底部 StatusBar**（高 28px，fs-sm，text-2）：左側為 `↓ 1.2 MB/s  ↑ 34 KB/s`、`3 個活動任務`；右側為連線狀態圓點（綠色已連線 / 黃色啟動中 / 紅色離線）加文字（例如「aria2 1.37.0」）。

### 7.3 TaskRow（高 64px，hover 時背景為 surface-hover，圓角 8px）
- 左側 32px 類型圖示（http / bt / magnet）。
- 中間第 1 行：檔名（fs-md、medium、單行省略）。第 2 行：4px 高的圓角進度條，顏色依狀態而定（active 為 accent、paused 為 text-3、error 為 danger、complete 為 success；寬度變化帶動畫）。第 3 行（fs-sm、text-2）：`12.3 MB / 1.21 GB · 3.4 MB/s · 剩餘 5:12`，paused 時顯示「已暫停」，error 時顯示「錯誤 (code)」。
- 右側操作按鈕平時**隱藏，hover 時才淡入**：暫停/繼續、開啟資料夾、刪除。已完成頁的操作為：開啟檔案、開啟資料夾、刪除。
- 空狀態：置中的大圖示、說明文字，以及「新建任務」按鈕。

### 7.4 對話框（PopupWindow 或覆蓋層，背景加半透明遮罩，卡片圓角 10px）
- **新建任務**：多行輸入框（每行一個 URL 或 Magnet，placeholder 加上說明）、「選擇 .torrent 檔案…」按鈕（選取後顯示檔名，可清除）、選填的儲存位置（預設顯示目前的 dir，可點選更改）、「取消」與「下載」按鈕（輸入為空時禁用）。開啟時 TextEdit 自動取得焦點。
- **刪除確認**：顯示「確定刪除「name」？」、勾選框「同時刪除本地檔案」（預設不勾）、取消按鈕，以及 danger 色的「刪除」按鈕。

### 7.5 設置頁（macOS 系統設定風格：分組卡片，每列左邊標籤、右邊控制項）
| 分組 | 項目 | 控制項 |
|---|---|---|
| 下載 | 下載資料夾 | 路徑文字（省略中段）+「選擇…」按鈕 |
| | 最大同時下載數 | SpinBox 1–64 |
| | 單伺服器連線數 | SpinBox 1–16 |
| | 單任務分片數 | SpinBox 1–64 |
| 速度 | 下載限速 / 上傳限速 | LineEdit（placeholder「0 = 不限速，例如 500K、2M」），失焦或 Enter 時提交，不合法時欄位下方顯示紅色提示並不提交 |
| 網路 | 代理伺服器 | LineEdit（placeholder `http://127.0.0.1:7890`；清空即 unset） |
| BitTorrent | 做種比例 | LineEdit（例如 1.0；0 = 下載完成即停止做種） |
| 外觀 | 主題 | 分段控制：跟隨系統 / 淺色 / 深色 |
| | 語言 | 分段控制：繁體中文 / English（即時切換） |
| 進階 | 同步狀態徽章 | ✓ 已同步 / 正在儲存… / ⚠ 需重啟後端（列出 keys）/ ✕ 第 N 行格式錯誤 / 檔案已存，後端未同步 |
| | 配置檔路徑 | 文字（可選取） |
| | 按鈕 | **「開啟 aria2.conf 進階配置」**（主按鈕樣式，顯眼）、「重新載入配置」、「重啟後端」（需要重啟時改為強調樣式） |

- SpinBox 數值變動時立即送出 ApplySetting（使用者連點時，由 Slint 端用 300ms 的 Timer 防抖）。
- 頁首的說明文字：「這裡僅提供常用選項。進階參數請直接編輯 aria2.conf，修改會自動同步。」

### 7.6 全域提示
- **Banner**（位於主內容區頂部，可關閉）：
  - aria2c 找不到：說明如何安裝或放置 aria2c.exe，並提供「重試」按鈕；
  - 啟動失敗：顯示 stderr 摘要，提供「開啟 aria2.conf」與「重試」；
  - conf 錯誤：「aria2.conf 第 N 行格式錯誤，已保留上次有效設定」，提供「開啟檔案」。
- **Toast**（右下角，3s 後自動消失）：任務已新增、新增失敗、配置已重新載入，等等。

### 7.7 i18n
- 所有使用者可見文字一律用 `@tr("English source")`；帶參數時用 `@tr("Line {0}: missing '='", line)`。
- `zh_TW` 的 `.po` 必須覆蓋 100% 的字串。驗證方式：寫一個小測試或腳本，掃描 `ui/**/*.slint` 中所有 `@tr("...")`，逐一檢查在 `.po` 裡都有非空的 msgstr。建議做成 `tests/i18n_coverage.rs`。
- 切換語言：呼叫 `slint::select_bundled_translation(..)`，並送出 `SavePrefs`。

---

## 8. 測試（本階段新增，全部要有）
- `view::format`、`view::diff`、`app::prefs`、`app::delete`、`controller::next_poll_interval`。
- `tests/config_watch_e2e.rs`（**檔案監聽防抖整合測試**）：在 tempdir 中建立 conf，用 `ConfigSync` + `watch` + `debounce(400ms)`：
  1. 連續快速外部寫入 5 次，最終只應收到 1 個防抖事件，且 `on_file_changed` 回傳 `Applied`，內容為最後一次寫入的值；
  2. 透過 `apply_ui_changes` 寫入後，收到的事件經 `on_file_changed` 回傳 `Ignored`（自寫入不會形成迴圈）；
  3. 寫入語法錯誤 → 回傳 `Invalid`，`ui_settings()` 不變；修正後 → 回傳 `Applied`。
- `tests/i18n_coverage.rs`。
- `controller` 整合測試（若系統有 aria2c）：使用自訂 `UiSink` 收集事件。啟動 → 收到 `Connected` → 送出 `ApplySetting(max-concurrent-downloads=3)` → 檢查 conf 檔已改、收到 `Synced` → 送出 `Shutdown` → 收到 `ShutdownComplete` → 確認無殘留進程。

## 9. 手動驗證（完成前自行執行一次）
用 `cargo run` 啟動，逐項確認：視窗不會彈出終端；狀態列顯示已連線；切換主題與語言正常；在設置頁修改分片數後 conf 檔對應行改變；用記事本修改 conf 存檔後，1 秒內 UI 更新；關閉視窗後 `Get-Process aria2c` 為空。可截圖存到 `docs/screenshots/`（若有辦法截圖）。
