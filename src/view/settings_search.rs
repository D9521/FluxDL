//! Bilingual keyword search index for the Settings page (independent of Slint).

use crate::app::prefs::Lang;

/// A single searchable setting entry pointing to its section index in `SettingsPage`.
#[derive(Debug, Clone, Copy)]
pub struct SettingIndexEntry {
    pub section_index: i32,
    pub title_en: &'static str,
    pub title_zh: &'static str,
    pub category_en: &'static str,
    pub category_zh: &'static str,
    pub keywords: &'static str,
}

/// Localized search hit returned to the Settings sidebar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettingsSearchResult {
    pub title: String,
    pub category: String,
    pub section_index: i32,
}

/// Static search index covering all Settings page categories and aria2 keys.
pub const INDEX: &[SettingIndexEntry] = &[
    // 0: Downloads
    SettingIndexEntry {
        section_index: 0,
        title_en: "Download folder",
        title_zh: "預設下載資料夾",
        category_en: "Download Settings",
        category_zh: "下載設定",
        keywords: "dir folder path save location 下載 資料夾 目錄 路徑 儲存",
    },
    SettingIndexEntry {
        section_index: 0,
        title_en: "Max concurrent downloads",
        title_zh: "同時下載任務數",
        category_en: "Download Settings",
        category_zh: "下載設定",
        keywords: "max-concurrent-downloads concurrent queue parallel 同時 併發 佇列 任務數",
    },
    SettingIndexEntry {
        section_index: 0,
        title_en: "Connections per server / Segments",
        title_zh: "單伺服器連線數與分段數",
        category_en: "Download Settings",
        category_zh: "下載設定",
        keywords: "max-connection-per-server split threads segments 連線 分段 線程 執行緒",
    },
    SettingIndexEntry {
        section_index: 0,
        title_en: "Resume / Auto-rename / Overwrite",
        title_zh: "斷點續傳、自動更名與覆蓋",
        category_en: "Download Settings",
        category_zh: "下載設定",
        keywords: "continue auto-file-renaming allow-overwrite resume duplicate 續傳 更名 覆蓋 重複",
    },
    SettingIndexEntry {
        section_index: 0,
        title_en: "File pre-allocation & Disk cache",
        title_zh: "檔案預分配與磁碟快取",
        category_en: "Download Settings",
        category_zh: "下載設定",
        keywords: "file-allocation disk-cache falloc prealloc ssd hdd cache 快取 緩存 磁碟 預分配",
    },
    SettingIndexEntry {
        section_index: 0,
        title_en: "Verify file integrity",
        title_zh: "下載後驗證檔案完整性",
        category_en: "Download Settings",
        category_zh: "下載設定",
        keywords: "check-integrity checksum hash verify 完整性 校驗 驗證 雜湊",
    },
    // 1: Speed Limits
    SettingIndexEntry {
        section_index: 1,
        title_en: "Global download / upload limit",
        title_zh: "全域下載與上傳限速",
        category_en: "Speed Limits",
        category_zh: "速度限制",
        keywords: "max-overall-download-limit max-overall-upload-limit speed throttle bandwidth 限速 速度 頻寬 上傳 下載",
    },
    SettingIndexEntry {
        section_index: 1,
        title_en: "Per-task speed & lowest speed limit",
        title_zh: "單任務限速與最低速度門檻",
        category_en: "Speed Limits",
        category_zh: "速度限制",
        keywords: "max-download-limit max-upload-limit lowest-speed-limit task speed 單任務 限速 最低速度",
    },
    // 2: Network & Connection
    SettingIndexEntry {
        section_index: 2,
        title_en: "Proxy server & bypass hosts",
        title_zh: "代理伺服器與直連白名單",
        category_en: "Network & Connection",
        category_zh: "網路與連線",
        keywords: "all-proxy no-proxy proxy http https clash v2ray 代理 網路 直連 白名單",
    },
    SettingIndexEntry {
        section_index: 2,
        title_en: "Custom User-Agent",
        title_zh: "自訂 User-Agent",
        category_en: "Network & Connection",
        category_zh: "網路與連線",
        keywords: "user-agent ua chrome browser header 瀏覽器 偽裝 標頭",
    },
    SettingIndexEntry {
        section_index: 2,
        title_en: "Timeout & retry policy",
        title_zh: "連線逾時與重試策略",
        category_en: "Network & Connection",
        category_zh: "網路與連線",
        keywords: "timeout max-tries retry-wait retry 逾時 超時 重試 間隔",
    },
    // 3: BitTorrent
    SettingIndexEntry {
        section_index: 3,
        title_en: "Seed ratio & max seed time",
        title_zh: "做種分享率與最長做種時間",
        category_en: "BitTorrent",
        category_zh: "BitTorrent",
        keywords: "seed-ratio seed-time bt bittorrent torrent seeding 做種 分享率 種子 磁力",
    },
    SettingIndexEntry {
        section_index: 3,
        title_en: "DHT / PEX / LPD / BT peers & ports",
        title_zh: "DHT、PEX、LPD 與 BT 監聽連接埠",
        category_en: "BitTorrent",
        category_zh: "BitTorrent",
        keywords: "enable-dht enable-peer-exchange bt-enable-lpd bt-max-peers listen-port bt-save-metadata bt-force-encryption bt encryption metadata 加密 節點 連接埠 磁力",
    },
    SettingIndexEntry {
        section_index: 3,
        title_en: "BitTorrent trackers (update public list)",
        title_zh: "自訂與一鍵更新公開 BT Trackers",
        category_en: "BitTorrent",
        category_zh: "BitTorrent",
        keywords: "bt-tracker tracker trackerslist public bt 追蹤器 伺服器 更新 公開",
    },
    // 4: Aria2 RPC
    SettingIndexEntry {
        section_index: 4,
        title_en: "Browser extension RPC & CORS",
        title_zh: "瀏覽器接管、RPC 端點與 CORS",
        category_en: "Aria2 RPC",
        category_zh: "Aria2 RPC",
        keywords: "rpc rpc-listen-port rpc-secret rpc-allow-origin-all rpc-listen-all cors browser extension token 瀏覽器 接管 擴充 密鑰 連接埠",
    },
    // 5: Behavior
    SettingIndexEntry {
        section_index: 5,
        title_en: "Minimize to tray & startup",
        title_zh: "關閉縮至托盤與開機啟動",
        category_en: "Behavior",
        category_zh: "一般行為",
        keywords: "close-to-tray autostart tray startup login minimize 托盤 背景 開機 啟動 最小化",
    },
    SettingIndexEntry {
        section_index: 5,
        title_en: "Notifications & clipboard monitoring",
        title_zh: "完成通知與剪貼簿監聽",
        category_en: "Behavior",
        category_zh: "一般行為",
        keywords: "notify clipboard watch prefill delete files 通知 剪貼簿 監聽 自動帶入 刪除",
    },
    SettingIndexEntry {
        section_index: 5,
        title_en: "After all downloads complete (Sleep / Shutdown)",
        title_zh: "全部完成後自動睡眠或關機",
        category_en: "Behavior",
        category_zh: "一般行為",
        keywords: "after-all-done sleep shutdown power 關機 睡眠 休眠 電源 完成後",
    },
    // 6: Appearance
    SettingIndexEntry {
        section_index: 6,
        title_en: "Theme & display language",
        title_zh: "主題色系與介面語言",
        category_en: "Appearance",
        category_zh: "外觀與語言",
        keywords: "theme dark light system language zh_tw english 外觀 主題 深色 淺色 語言 繁體中文 英文",
    },
    // 7: Advanced
    SettingIndexEntry {
        section_index: 7,
        title_en: "Software updates & GitHub auto-update",
        title_zh: "軟體更新與 GitHub 自動更新",
        category_en: "Advanced",
        category_zh: "進階配置",
        keywords: "update auto-update github release version upgrade check 更新 自動更新 版本 升級 檢查",
    },
    SettingIndexEntry {
        section_index: 7,
        title_en: "aria2.conf path, session save & log level",
        title_zh: "aria2.conf 路徑、工作階段與日誌等級",
        category_en: "Advanced",
        category_zh: "進階配置",
        keywords: "aria2.conf conf path save-session-interval log-level reload restart 配置 設定檔 日誌 重載 重啟",
    },
];

/// Searches the bilingual settings index and returns up to `limit` matching entries.
#[must_use]
pub fn search_settings(query: &str, lang: Lang, limit: usize) -> Vec<SettingsSearchResult> {
    if limit == 0 {
        return Vec::new();
    }
    let tokens: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
    if tokens.is_empty() {
        return Vec::new();
    }

    let mut hits = Vec::new();
    for entry in INDEX {
        if !tokens.iter().all(|tok| entry_matches_token(entry, tok)) {
            continue;
        }
        let (title, category) = match lang {
            Lang::ZhTw => (entry.title_zh, entry.category_zh),
            Lang::En => (entry.title_en, entry.category_en),
        };
        hits.push(SettingsSearchResult {
            title: title.to_string(),
            category: category.to_string(),
            section_index: entry.section_index,
        });
        if hits.len() >= limit {
            break;
        }
    }
    hits
}

fn entry_matches_token(entry: &SettingIndexEntry, needle_lower: &str) -> bool {
    [
        entry.title_en,
        entry.title_zh,
        entry.category_en,
        entry.category_zh,
        entry.keywords,
    ]
    .into_iter()
    .any(|field| contains_case_insensitive(field, needle_lower))
}

fn contains_case_insensitive(haystack: &str, needle_lower: &str) -> bool {
    if needle_lower.is_ascii() {
        let needle_bytes = needle_lower.as_bytes();
        return haystack
            .as_bytes()
            .windows(needle_bytes.len())
            .any(|window| window.eq_ignore_ascii_case(needle_bytes));
    }
    haystack.contains(needle_lower) || haystack.to_lowercase().contains(needle_lower)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bilingual_search_finds_expected_sections() {
        let proxy_zh = search_settings("代理", Lang::ZhTw, 8);
        assert!(proxy_zh.iter().any(|r| r.section_index == 2));

        let cache_zh = search_settings("快取", Lang::ZhTw, 8);
        assert!(cache_zh.iter().any(|r| r.section_index == 0));

        let bt_en = search_settings("tracker", Lang::En, 8);
        assert!(bt_en.iter().any(|r| r.section_index == 3));

        let tray_zh = search_settings("托盤", Lang::ZhTw, 8);
        assert!(tray_zh.iter().any(|r| r.section_index == 5));

        let speed_zh = search_settings("限速", Lang::ZhTw, 8);
        assert!(speed_zh.iter().any(|r| r.section_index == 1));

        let rpc_en = search_settings("RPC", Lang::En, 8);
        assert!(rpc_en.iter().any(|r| r.section_index == 4));

        assert_eq!(search_settings("   ", Lang::En, 8), Vec::new());
        assert_eq!(search_settings("proxy", Lang::En, 0), Vec::new());
    }
}
