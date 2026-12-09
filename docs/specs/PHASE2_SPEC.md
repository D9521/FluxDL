# Phase 2 規格：核心後端與無損配置引擎

> 本規格是實作依據。若需偏離，請在回報中說明理由。

## 0. 骨架

```
Cargo.toml   # name = "fluxdl", edition = "2024"
src/lib.rs   # pub mod config_sync; pub mod rpc_client; pub mod process_manager;
src/main.rs  # Phase 2 只放佔位 main（Phase 3 再接 Slint）
```

依賴：`tokio`（`rt`、`time`、`sync`、`net`、`io-util`、`macros`）、`serde`（derive）、`serde_json`、`notify`、`base64`、`getrandom`、`dirs`；Windows 平台另加 `windows-sys`，並放在 `[target.'cfg(windows)'.dependencies]` 下，features 只開實際用到的。
dev 依賴：`tempfile`、`tokio`（額外開 `test-util`）。

```toml
[profile.release]
opt-level = "z"
lto = "fat"
codegen-units = 1
strip = true
panic = "abort"
```

---

## 1. `config_sync::document` — 行級無損解析與修補（★最重要）

### 1.1 aria2 解析語義（必須與 aria2 1.37 一致）
aria2 的 `OptionParser` 對每一行的處理：
- **該行第一個字元**是 `#` → 註釋（注意：前面有空白的 `  #` 不算註釋。aria2 會把它當成 key `#...`，所以我們將其判為 `Invalid`，提示使用者）。
- 以第一個 `=` 切分 key/value，兩邊 trim 空白；key 為空 → aria2 忽略該行（判為 `Invalid`，提示使用者）。
- 只含空白的行 → `Blank`。
- 非空、非註釋、且不含 `=` 的行 → `Invalid`。
- **aria2 沒有行內註釋**：`dir=C:\a#b` 的 value 就是 `C:\a#b`。
- 同一個 key 出現多次時，**後者覆蓋前者**。

### 1.2 資料模型
```rust
pub enum Eol { Lf, CrLf }
pub struct ConfDocument {
    lines: Vec<Line>,          // 原文保留
    eol: Eol,                  // 依檔案中第一個換行判定，預設依平台
    bom: bool,                 // UTF-8 BOM
    trailing_newline: bool,
}
enum Line {
    Blank(String),
    Comment(String),
    Entry { raw: String, key: String, value: String, value_start: usize }, // value_start：raw 中 value 起點的 byte offset
    Invalid { raw: String },
}
pub struct ParseIssue { pub line: usize /* 1-based */, pub kind: IssueKind }
pub enum IssueKind { MissingEquals, EmptyKey, IndentedComment }
```

### 1.3 API
```rust
impl ConfDocument {
    pub fn parse(text: &str) -> Self;              // 永不失敗
    pub fn render(&self) -> String;                // 未修改時與輸入 byte-identical（含 BOM、CRLF、檔尾有無換行）
    pub fn get(&self, key: &str) -> Option<&str>;  // 最後一個生效值
    pub fn effective(&self) -> BTreeMap<String, String>;
    pub fn issues(&self) -> Vec<ParseIssue>;
    pub fn set(&mut self, key: &str, value: &str) -> Result<PatchOutcome, PatchError>;
    pub fn unset(&mut self, key: &str) -> bool;    // 是否有變更
}
pub enum PatchOutcome { Unchanged, Updated, Uncommented, Appended }
pub enum PatchError { InvalidKey, InvalidValue } // key 必須符合 ^[a-z0-9][a-z0-9-]*$；value 不得含 \r \n 或其他控制字元
```

### 1.4 `set` 演算法
1. 若存在生效的 Entry，**只修補最後一個**：值相同 → `Unchanged`；否則保留 `raw[..value_start]`（縮排、key、`=` 兩側空白）並替換 value → `Updated`。
2. 否則找出**最後一個**符合 `^#+\s*KEY\s*=` 的 Comment 行（KEY 必須完全相同，不能只是前綴相同）→ 去掉開頭的 `#` 與空白，寫成 `KEY=value` → `Uncommented`。
3. 否則追加到檔尾：若尚無標記行 `# ==== FluxDL managed settings ====`，先補一個空行再寫入標記行（全檔只建立一次）；再追加 `KEY=value`。若原檔尾沒有換行，先補上。結果 → `Appended`。

### 1.5 `unset`
把該 key **所有**生效的 Entry 行改為 `#` + 原文（只處理最後一個的話，前面的重複項會重新生效）。不刪除任何行。

### 1.6 必要測試（全部要有）
- 未修改時 round-trip byte-identical：LF、CRLF、BOM、檔尾無換行、混合空行/註釋/Invalid 行
- `set` 後只有目標行改變（逐行 diff 斷言其他行完全相同）
- 保留未知進階參數與使用者註釋
- 保留 `key = value` 的空白風格
- 有重複 key 時修補最後一個
- 取消註釋：`#split=5`、`# split = 5`、`##split=5`；**不會**誤改 `# split the file into pieces`、`#splitter=1`
- 追加缺失 key；連續追加只建立一個標記區塊；追加時沿用 CRLF
- 檔尾沒有換行時追加不會黏行
- `unset` 註釋掉所有重複項
- value 含 `#`、`=`、Windows 路徑、Unicode（如 `dir=D:\下載`）
- Invalid 行回報正確行號與種類，且不影響其他行解析
- 非法 key/value 回傳 `PatchError`

---

## 2. `config_sync::atomic`
```rust
pub fn atomic_write(path: &Path, bytes: &[u8]) -> io::Result<()>;
// 內部可測版本：在 rename 前注入 hook，模擬中途失敗
fn atomic_write_with(path: &Path, bytes: &[u8], before_rename: impl FnOnce(&Path) -> io::Result<()>) -> io::Result<()>;
```
- 臨時檔放在**同一目錄**：`.{filename}.{pid}.{seq}.tmp`；流程為 `write_all` → `sync_all` → `fs::rename`。
- rename 遇到 Windows 共享衝突（`raw_os_error` 為 5 或 32）或 `PermissionDenied` 時，以 20/40/80/160/320ms 退避重試 5 次。
- 任何失敗都要刪除臨時檔，且原檔保持不變。
- 測試：成功覆寫；hook 回傳錯誤時原檔內容不變且目錄無 `.tmp` 殘留；目標不存在時可建立。

---

## 3. `config_sync::schema`
```rust
pub enum ValueKind { Path, Int { min: u32, max: u32 }, Speed, Ratio, Proxy }
pub struct SettingSpec { pub key: &'static str, pub kind: ValueKind, pub aria2_default: Option<&'static str> }
pub const UI_SETTINGS: &[SettingSpec];  // 白名單 8 項，見下表
pub fn validate(kind: &ValueKind, v: &str) -> Result<(), ValueError>;
pub fn is_hot_reloadable(key: &str) -> bool;
```

| key | kind | aria2_default |
|---|---|---|
| dir | Path（非空） | None（aria2 預設為 cwd，因此刪除時需重啟） |
| max-concurrent-downloads | Int 1..=64 | "5" |
| max-connection-per-server | Int 1..=16 | "1" |
| split | Int 1..=64 | "5" |
| max-overall-download-limit | Speed | "0" |
| max-overall-upload-limit | Speed | "0" |
| all-proxy | Proxy | "" |
| seed-ratio | Ratio | "1.0" |

- `Speed`：`^\d+(\.\d+)?[KkMm]?$`，`0` 表示不限速。
- `Ratio`：浮點數 ≥ 0。
- `Proxy`：空字串，或 `[scheme://][user:pass@]host:port`，scheme 限 `http`/`https`，且 port 在 1..=65535。
- `is_hot_reloadable`：依 aria2 手冊 `changeGlobalOption`，可熱更新的鍵為：`bt-max-open-files`、`download-result`、`keep-unfinished-download-result`、`log`、`log-level`、`max-concurrent-downloads`、`max-download-result`、`max-overall-download-limit`、`max-overall-upload-limit`、`optimize-concurrent-downloads`、`save-cookies`、`save-session`、`server-stat-of`，**再加上所有「Input File」選項**（排除 `checksum`、`index-out`、`out`、`pause`、`select-file`）。請依 aria2 1.37 手冊完整列出 Input File 選項，例如 `all-proxy`、`dir`、`split`、`max-connection-per-server`、`seed-ratio`、`seed-time`、`bt-tracker`、`user-agent`、`header`、`continue`、`max-download-limit`、`min-split-size`、`timeout`、`max-tries`、`retry-wait` …。**不在表中的一律視為需要重啟**，例如 `rpc-*`、`enable-rpc`、`listen-port`、`enable-dht`、`disk-cache`、`input-file`。

---

## 4. `config_sync::template`
```rust
pub struct DataPaths { pub dir: PathBuf, pub conf: PathBuf, pub session: PathBuf, pub ui_ini: PathBuf }
pub fn resolve_data_dir(exe_dir: &Path) -> PathBuf; // exe 同級目錄有 `portable` 檔 → exe_dir/data；否則 dirs::config_dir()/FluxDL
pub fn ensure_initialized(dir: &Path, download_dir: &Path) -> io::Result<DataPaths>;
pub fn render_default_conf(download_dir: &Path, session: &Path) -> String;
```
- `aria2.conf` 以 `OpenOptions::new().write(true).create_new(true)` 建立，已存在就**絕不覆寫**；`aria2.session` 不存在時建立空檔。
- 模板內容：分區註釋（繁中、簡潔）——【基本設定】白名單鍵（`all-proxy` 以註釋形式列出）、【RPC】`enable-rpc=true`、`rpc-listen-port=6800`、`#rpc-secret=`、【Session】`input-file`、`save-session`（絕對路徑）、`save-session-interval=30`、`continue=true`、【BT】常用參數、【進階範例】以註釋列出常見進階參數。
- 測試：首次建立兩個檔案；第二次呼叫不改動既有內容；模板經 `ConfDocument::parse` 後**無 issues**，且所有白名單鍵都能通過 `validate`。

---

## 5. `config_sync::watcher`
```rust
pub struct ConfWatcher { _inner: notify::RecommendedWatcher }
pub fn watch(conf: &Path, tx: tokio::sync::mpsc::UnboundedSender<()>) -> notify::Result<ConfWatcher>;
pub fn debounce(rx: UnboundedReceiver<()>, dur: Duration) -> UnboundedReceiver<()>; // 在 tokio task 中合併事件：最後一個事件後靜默 dur 才送出一次
```
- **監聽父目錄**（NonRecursive），只轉發檔名等於 conf 檔名的事件（Windows 不分大小寫）。原因：編輯器常以「寫臨時檔 + rename」方式保存。
- 預設 debounce 為 400ms。
- 測試：`debounce` 使用 `tokio::time::pause()`，驗證 10 個連續事件只輸出 1 次、間隔超過 dur 的事件各輸出 1 次。另做一個真實檔案寫入的 watcher 測試：用 tempdir 寫檔後在 5s 內收到事件；寫入同目錄的其他檔案則不會觸發。

---

## 6. `config_sync` 門面（mod.rs）
```rust
pub struct ConfigSync { path: PathBuf, doc: ConfDocument, last_content: String, last_valid: BTreeMap<String,String> }
pub struct UiSettings { pub values: BTreeMap<&'static str, String> } // 白名單 8 項目前的有效值（缺少時用 aria2_default 或空字串）
pub enum ExternalChange {
    Ignored,                                  // 內容與 last_content 相同（自身寫入，或沒有實際變更）
    Applied { hot: Vec<(String, String)>, restart_required: Vec<String>, ui: UiSettings },
    Invalid { issues: Vec<ParseIssue>, bad_values: Vec<(String /*key*/, usize /*line*/)> }, // 保留上一次有效狀態
}
impl ConfigSync {
    pub fn load(path: &Path) -> io::Result<Self>;
    pub fn ui_settings(&self) -> UiSettings;
    pub fn issues(&self) -> Vec<ParseIssue>;
    /// UI 修改：先全部 validate，再逐一 set/unset（None = unset）→ 原子寫入一次 → 更新 last_content/last_valid。
    /// 回傳需要推送給 changeGlobalOption 的 (key, value)（unset 時推送 aria2_default；沒有 default 的放進 restart_required）。
    pub fn apply_ui_changes(&mut self, changes: &[(&str, Option<&str>)]) -> Result<UiApplyResult, ConfigError>;
    /// 外部修改：重新讀檔 → 與 last_content 比較 → parse → 有語法問題或白名單值不合法就回傳 Invalid → 否則與 last_valid 做 diff 分類。
    pub fn on_file_changed(&mut self) -> io::Result<ExternalChange>;
}
```
- **diff 規則**：新增或修改的鍵 → `is_hot_reloadable` 為真放進 `hot`，否則放進 `restart_required`；被刪除的鍵 → 若是白名單且有 `aria2_default` 則把 `(key, default)` 放進 `hot`，否則放進 `restart_required`。
- **自寫入抑制靠內容比對**，不依賴時間窗：`apply_ui_changes` 寫入後立刻更新 `last_content`，因此 watcher 回呼時 `on_file_changed` 會回傳 `Ignored`。
- 測試：UI 修改後檔案只有目標行變更；UI 修改後立即呼叫 `on_file_changed` 回傳 `Ignored`；外部修改 hot 鍵；外部修改 `rpc-listen-port` 歸入 restart_required；外部刪除 `split` 會推送 `"5"`；外部寫入語法錯誤或 `split=abc` 回傳 Invalid，且 `ui_settings()` 仍為舊值；修正錯誤後再次呼叫回傳 Applied。

---

## 7. `rpc_client`

### 7.1 `transport.rs` — 極簡 HTTP/1.1（只連 127.0.0.1）
```rust
pub struct HttpTransport { addr: SocketAddr, conn: Option<BufReader<TcpStream>>, timeout: Duration }
pub async fn post_json(&mut self, path: &str, body: &[u8]) -> Result<(u16, Vec<u8>), TransportError>;
```
- 請求帶 `Host`、`Content-Type: application/json`、`Content-Length`、`Connection: keep-alive`。
- 回應：解析狀態行與標頭（不分大小寫）；**body 長度以 `Content-Length` 為準**（aria2 一定會帶），另需支援 `Transfer-Encoding: chunked` 作為保險。收到 `Connection: close` 時用完即丟棄連線。
- 重用的連線若寫入或讀取失敗（伺服器已關閉 keep-alive 連線）→ 重新連線並重試**一次**。整個請求套用 `tokio::time::timeout`。
- 回應大小上限 64 MB，防止異常資料耗盡記憶體。

### 7.2 `mod.rs` — `Aria2Rpc`
```rust
pub struct Aria2Rpc { transport: HttpTransport, secret: Option<String>, next_id: u64 }
pub async fn call<T: DeserializeOwned>(&mut self, method: &str, params: Vec<Value>) -> Result<T, RpcError>;
pub async fn multicall(&mut self, calls: Vec<(&str, Vec<Value>)>) -> Result<Vec<Result<Value, RpcError>>, RpcError>;
pub enum RpcError { Transport(TransportError), Rpc { code: i64, message: String }, Decode(String) }
```
- 若有 secret，在 params 最前面插入 `"token:<secret>"`。`system.multicall` 的 token 要放在**每個子呼叫**的 params 裡，外層不放。
- multicall 回應的每一項，要嘛是 `[result]`（單元素陣列），要嘛是 `{code, message}`（fault），都需正確解析。
- HTTP 狀態碼為 4xx/5xx 時，仍嘗試把 body 解析成 JSON-RPC error。

### 7.3 `methods.rs`
`get_version`、`add_uri(uris, options)`、`add_torrent(bytes, options)`（base64）、`pause`/`unpause`/`force_pause`、`pause_all`/`unpause_all`、`remove`/`force_remove`/`remove_download_result`、`tell_status(gid, keys)`、`get_files(gid)`、`get_global_option`、`change_global_option(map)`、`shutdown`/`force_shutdown`、`save_session`，以及：
```rust
pub async fn poll_snapshot(&mut self) -> Result<Snapshot, RpcError>; // 一次 multicall：getGlobalStat + tellActive(keys) + tellWaiting(0,1000,keys) + tellStopped(0,1000,keys)
pub const TASK_KEYS: &[&str] = &["gid","status","totalLength","completedLength","uploadLength","downloadSpeed","uploadSpeed","connections","errorCode","errorMessage","dir","files","bittorrent","infoHash","numSeeders","seeder"];
```

### 7.4 `types.rs`
aria2 的數值都以**字串**回傳，需用自定義 deserialize 轉成 `u64`。
`GlobalStat { download_speed, upload_speed, num_active, num_waiting, num_stopped, num_stopped_total }`
`DownloadStatus { gid, status: TaskStatus(Active|Waiting|Paused|Error|Complete|Removed), total_length, completed_length, upload_length, download_speed, upload_speed, connections, error_code: Option<String>, error_message: Option<String>, dir, files: Vec<FileEntry>, bittorrent: Option<BtInfo>, info_hash: Option<String> }`
輔助方法：`display_name()`（優先序：bt info name → 第一個檔案路徑的檔名 → 第一個 uri 的最後一段 → gid）、`progress() -> f32`、`eta_secs() -> Option<u64>`、`is_bt_metadata()`（magnet 下載 metadata 階段）。

### 7.5 測試
在測試中用 `tokio::net::TcpListener` 寫 mock HTTP server，驗證：token 注入（含 multicall 子呼叫）、keep-alive 連線重用、伺服器關閉連線後自動重連、chunked 回應、`{code, message}` 錯誤映射、multicall 中混合成功與 fault、`types` 的字串數字解析、`display_name` 的優先序。

---

## 8. `process_manager`
```rust
pub fn find_aria2c(exe_dir: &Path, path_env: Option<&OsStr>) -> Option<PathBuf>;
pub fn generate_secret() -> io::Result<String>;        // getrandom 32 bytes → 64 hex
pub fn pick_port(preferred: u16) -> io::Result<u16>;   // preferred 可 bind 就用它，否則 bind :0 取得系統分配的埠
pub struct SpawnConfig { pub aria2c: PathBuf, pub conf: PathBuf, pub port: u16, pub secret: String }
pub struct Aria2Process { child: Child, stderr_tail: Arc<Mutex<VecDeque<u8>>> /* 最多 8KB */, #[cfg(windows)] job: JobHandle }
impl Aria2Process {
    pub fn spawn(cfg: &SpawnConfig) -> io::Result<Self>;
    pub async fn wait_ready(&mut self, rpc: &mut Aria2Rpc, deadline: Duration) -> Result<String /*version*/, StartError>;
    pub async fn shutdown(mut self, rpc: &mut Aria2Rpc) -> ShutdownReport; // shutdown → 等 3s → forceShutdown → 等 2s → kill + wait
}
pub enum StartError { Exited { code: Option<i32>, stderr_tail: String }, Timeout, Io(io::Error) }
```
- **定位順序**：`exe_dir/aria2c(.exe)` → PATH。**scoop shim 處理**：若找到的 exe 旁邊有同名 `.shim` 檔（內容為 `path = "C:\...\aria2c.exe"`），解析出真實路徑並改用它，避免多出一層 shim 進程。
- **啟動參數**：`--conf-path=<conf> --enable-rpc=true --rpc-listen-port=<port> --rpc-secret=<secret> --stop-with-process=<std::process::id()>`；stdout 設為 null；stderr 設為 piped，由背景執行緒持續讀入 ring buffer。
- **Windows**：`CommandExt::creation_flags(0x08000000 /* CREATE_NO_WINDOW */)`；建立 Job Object 並設定 `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`，spawn 後立即 `AssignProcessToJobObject`。Job handle 隨 `Aria2Process` drop 時關閉。
- **`wait_ready`**：輪詢 `aria2.getVersion`，退避間隔 100ms → 200 → 400 → 800 → 1600（之後固定 1600）。每次輪詢前檢查 `try_wait`，進程已提早退出就回傳 `Exited`，附帶 stderr 尾段。
- **`Drop`**：若 `shutdown` 沒被呼叫過，就 `kill` 子進程（最後保險）。
- **測試**：`find_aria2c` 用 tempdir 模擬 exe 目錄、PATH 與 `.shim` 檔；`generate_secret` 驗證長度與 hex 格式、兩次結果不同；`pick_port` 在埠被占用時回傳其他埠。**整合測試** `tests/aria2_lifecycle.rs`：用 `find_aria2c` 在系統上找 aria2c（找不到就印出 skip 並直接通過）→ 以 tempdir 內的模板 conf 啟動 → `wait_ready` → `poll_snapshot` → `add_uri` 加入一個 `http://127.0.0.1:<一個關閉的埠>/x` 並暫停 → `change_global_option` 後用 `get_global_option` 確認生效 → `shutdown` → 斷言子進程已退出。另做一個 conf 含非法值的測試（例如 `max-connection-per-server=999`，aria2 一定會拒絕；未知選項的行為依版本而異，不要拿它當測試依據），斷言回傳 `StartError::Exited` 且 stderr_tail 非空。
