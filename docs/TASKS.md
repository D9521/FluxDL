# FluxDL 任務追蹤

| 階段 | 狀態 |
|---|---|
| Phase 1 環境探測與架構設計 | ✅ 完成（[ARCHITECTURE.md](ARCHITECTURE.md)） |
| Phase 2 核心後端與無損配置引擎 | ✅ 完成（規格：[specs/PHASE2_SPEC.md](specs/PHASE2_SPEC.md)） |
| Phase 3 Slint 前端與狀態綁定 | ✅ 完成（規格：[specs/PHASE3_SPEC.md](specs/PHASE3_SPEC.md)） |
| Phase 4 整合驗證與體積交付 | ✅ 完成（驗收：[ACCEPTANCE.md](ACCEPTANCE.md)） |
| Phase 5 體驗強化、安全硬化與架構重構（P0–P3） | ✅ 完成 |

## 開發環境
- [x] rustup + stable-x86_64-pc-windows-msvc（Rust Edition 2024）
- [x] VS 2022 Build Tools（VCTools + Windows SDK `rc.exe`）
- [x] aria2c 1.37.0

## 已完成里程碑

### Phase 2–4（核心與初版交付）
- [x] 無損雙向 `aria2.conf` 同步引擎（`document` / `atomic` / `schema` / `template` / `watcher`）
- [x] 僅限 `127.0.0.1` 的極簡 HTTP/1.1 keep-alive JSON-RPC 傳輸層與方法封裝
- [x] `aria2c` 進程生命週期管理（定位、`CREATE_NO_WINDOW`、Windows Job Object 防孤兒、優雅退出）
- [x] Slint 原生介面（下載中 / 已完成 / 8 分類設定頁）、繁中／英文即時切換與深淺主題
- [x] 系統托盤常駐與視窗銷毀低記憶體機制（Software 優先渲染器、前景 ~6–10 MB、托盤 < 1 MB）
- [x] 單實例轉交（`WM_COPYDATA`）、拖放接管、工作列進度條、公開 Trackers 更新與 GitHub 自更新

### Phase 5（P0–P3 審查、硬化與打磨）
- [x] 靜態防線硬化：`Cargo.toml` `[lints]` + `clippy.toml`，零 `unwrap`/`expect`/`panic`、零 Slint binding-loop 警告
- [x] **P0 / P1（#1–#12）**：安全硬化（自更新 SHA-256／Zip-Slip／PE 校驗、RPC 暴露自動強密鑰、symlink 安全刪除、傳輸層大小上限與非冪等 EOF 防護）、架構解耦與核心體驗補齊
- [x] **P2（#13–#16）**：
  - [x] #13 狀態列下載／上傳快捷限速與自訂輸入驗證、BT 選檔全選／取消全選／反選與載入中／未套用關閉提醒、下載中／已完成獨立搜尋、空篩選清除與已完成排序
  - [x] #14 核心元件 `FocusScope` 鍵盤導覽與 A11y 屬性、純圖示按鈕 Tooltip、新建任務純空白驗證與 `submit-if-valid()` 統一、確認對話框 `Enter` 確認
  - [x] #15 台灣繁中術語統一（「設定」／「全域」、設定搜尋分類同步）、補齊遺漏 `@tr(...)`、強化 `tests/i18n_coverage.rs`（佔位符一致、孤兒 `msgid` 與術語檢查）並清理過時條目
  - [x] #16 清理未實例化 `ErrorDetailDialog`、合併 `FluxSegmented2`/`3` 為統一 `FluxSegmented`、移除未使用 callback、補齊標題列圖示置中並以 `Theme.sidebar-width` 取代硬編 `204px`
- [x] **P3（#17–#20）**：
  - [x] #17 補齊 `bridge_sync`、`controller`（`CompletionTracker` / `SyncTracker` / mock `TcpListener` `tasks.rs` / `config.rs`）、`transport.rs`、`delete.rs`、`process_manager` 單元測試與跨模組 `schema_consistency` 測試
  - [x] #18 拆分超長檔案至 800 行以內（`controller/{mod,lifecycle,snapshot}.rs`、`callbacks/{mod,tasks,settings,prefs}.rs`、`schema/{mod,validators,hot_keys}.rs`、`updater/{mod,github,script}.rs`、`ui/app.slint` 結構體分組設定）
  - [x] #19 補齊 GPL-3.0 `LICENSE`、`Cargo.toml` 中繼資料、`.gitignore`、`.github/workflows/ci.yml`、`scripts/package-release.ps1`、`assets/fluxdl.rc` `VS_VERSION_INFO` 與 `build.rs` release `rc.exe` 阻斷保護
  - [x] #20 同步更新 `docs/` 全部架構／驗收／任務／規範文件與 `README.md`
