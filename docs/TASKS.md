# FluxDL 任務追蹤

| 階段 | 狀態 |
|---|---|
| Phase 1 環境探測與架構確認 | ✅ 完成（[ARCHITECTURE.md](ARCHITECTURE.md)） |
| Phase 2 核心後端與無損配置引擎 | 🚧 進行中（規格：[specs/PHASE2_SPEC.md](specs/PHASE2_SPEC.md)） |
| Phase 3 Slint 前端與狀態綁定 | ⏳ |
| Phase 4 整合驗證與體積交付 | ⏳ |

## 環境
- [x] rustup + stable-x86_64-pc-windows-msvc（rustc 1.100.1）
- [x] VS 2022 Build Tools（VCTools）— 需要管理員權限，由使用者手動安裝
- [x] aria2c 1.37.0（scoop shim：`D:\software\scoop\shims\aria2c.exe`）

## Phase 2
- [x] 2.1 專案骨架（Cargo.toml、lib/bin 結構、release profile）
- [x] 2.2 `config_sync::document` 行級無損解析/修補 + 測試
- [x] 2.3 `config_sync::atomic` 原子寫入 + 測試
- [x] 2.4 `config_sync::schema` 白名單/校驗/熱更新分類 + 測試
- [x] 2.5 `config_sync::template` 首次初始化 + 測試
- [x] 2.6 `config_sync::watcher` 監聽 + debounce + 自寫入抑制 + 測試
- [x] 2.7 `config_sync` 門面（UI 修改 / 外部修改 / diff）+ 測試
- [x] 2.8 `rpc_client`（極簡 HTTP 傳輸、call/multicall、方法、型別）+ mock server 測試
- [x] 2.9 `process_manager`（定位、spawn、Job Object、健康檢查、優雅退出）+ 真實 aria2c 整合測試
- [ ] 2.10 `cargo test` 全部通過、clippy 零警告（指揮審查）
