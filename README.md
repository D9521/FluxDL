<p align="center">
  <img src="assets/app-icon.png" width="88" height="88" alt="FluxDL Logo" />
</p>

<h1 align="center">FluxDL</h1>

<p align="center">
  <strong>給 Windows 的極致輕量、現代極簡下載工具</strong><br />
  用上 <code>aria2</code> 的高速多線程下載力，卻幾乎不佔你的電腦資源。
</p>

<p align="center">
  <a href="https://github.com/D9521/FluxDL/releases/latest">
    <img src="https://img.shields.io/github/v/release/D9521/FluxDL?style=flat-square&color=4f46e5&label=%E6%9C%80%E6%96%B0%E7%89%88%E6%9C%AC" alt="Latest Release" />
  </a>
  <img src="https://img.shields.io/badge/Platform-Windows%2010%20%2F%2011-0ea5e9?style=flat-square" alt="Windows 10/11" />
  <a href="LICENSE">
    <img src="https://img.shields.io/badge/License-GPL--3.0-22c55e?style=flat-square" alt="License GPL-3.0" />
  </a>
</p>

<p align="center">
  <a href="https://github.com/D9521/FluxDL/releases/latest"><strong>⬇ 下載開箱即用版（Windows）</strong></a>
  &nbsp;·&nbsp;
  <a href="#介面一覽">介面一覽</a>
  &nbsp;·&nbsp;
  <a href="#快速開始">快速開始</a>
  &nbsp;·&nbsp;
  <a href="#三個最順手的日常用法">使用技巧</a>
  &nbsp;·&nbsp;
  <a href="PRODUCT.md">產品定義</a>
</p>

<br />

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/screenshots/downloads-dark.png" />
    <source media="(prefers-color-scheme: light)" srcset="assets/screenshots/downloads-light.png" />
    <img src="assets/screenshots/downloads-light.png" width="900" alt="FluxDL 主畫面" />
  </picture>
  <br />
  <sub>乾淨直覺的主畫面：支援淺色／深色主題與繁體中文／English 即時切換，進度、速度與狀態一目了然。</sub>
</p>

---

## 為什麼你會喜歡 FluxDL？

許多桌面下載軟體動輒佔用數百 MB 記憶體，或是介面複雜、廣告繁多。**FluxDL** 想做的很單純：把強大的 `aria2` 包裝成一個**打開就用、縮到背景幾乎感覺不到存在**的現代 Windows 原生小工具。

- **🪶 真的非常輕省，不拖慢電腦**
  原生程式單檔不到 12 MB；打開視窗時記憶體大約只佔 **6–10 MB**，縮進右下角系統托盤後甚至降到 **不到 1 MB**。沒在下載時自動安靜待命，也會避免不必要的重複寫入，溫柔對待你的 SSD。
- **⚡ 日常下載一次搞定**
  支援 HTTP / HTTPS / FTP 多線程下載、Magnet 磁力連結與 `.torrent` 種子檔案；可以一次貼上多行連結批次下載，也可以在多檔 BT 任務裡只勾選自己要的檔案。
- **🤝 跟你的 `aria2.conf` 和平共處**
  平常在設定頁面點一點就能調好路徑、限速、代理與 BT 參數；如果你習慣自己打開 `aria2.conf` 細調，FluxDL **100% 保留你寫的註釋與自訂設定**，存檔後還會自動同步生效。
- **🛡️ 純淨、省心、不留尾巴**
  無帳號、無廣告、無背景追蹤。支援開機靜默待命、下載完成通知、全部下完後自動休眠或關機，關閉退出時也會乾淨收尾，不留殘留背景程式。

---

## 介面一覽

<table>
  <tr>
    <td width="50%" align="center">
      <img src="assets/screenshots/downloads-light.png" alt="下載中主畫面（淺色模式）" />
      <br />
      <sub><strong>淺色主畫面</strong> — 狀態篩選、多維排序、即時搜尋與底部快速限速</sub>
    </td>
    <td width="50%" align="center">
      <img src="assets/screenshots/downloads-dark.png" alt="下載中主畫面（深色模式）" />
      <br />
      <sub><strong>深色主畫面</strong> — 跟隨系統或一鍵切換，夜間使用更舒適</sub>
    </td>
  </tr>
  <tr>
    <td width="50%" align="center">
      <img src="assets/screenshots/new-task-light.png" alt="新建下載任務視窗" />
      <br />
      <sub><strong>新建下載任務</strong> — 批次貼上連結、選取種子、記憶常用資料夾與可摺疊進階選項</sub>
    </td>
    <td width="50%" align="center">
      <img src="assets/screenshots/settings-light.png" alt="設定頁面" />
      <br />
      <sub><strong>簡潔設定頁</strong> — 8 大分類導航＋關鍵字搜尋，不用背指令也能輕鬆調整</sub>
    </td>
  </tr>
</table>

---

## 快速開始

只要 2 步，無需安裝任何外掛或環境：

1. 前往 **[Latest Releases](https://github.com/D9521/FluxDL/releases/latest)** 下載最新版的 `FluxDL-v*-win64.zip`。
2. 解壓縮到任意資料夾，直接雙擊 **`fluxdl.exe`** 即可開始使用（壓縮包內已附帶 `aria2c.exe`）。

> **💡 想做成隨身綠色版（Portable）？**
> 預設設定檔存放在系統的 `%APPDATA%\FluxDL\`。如果你希望所有設定跟著程式資料夾一起走，只要在 `fluxdl.exe` 旁邊建一個空白檔案命名為 **`portable`**（或 `portable.txt`），重開後就會自動改存到同目錄的 `data\` 資料夾裡。

---

## 三個最順手的日常用法

### 1. 快速丟連結、批次建單與挑檔下載
- 點右上角 **「＋ 新建任務」**（或按 `Ctrl+N`），可以一次貼上多行網址或磁力連結，也能直接把 `.torrent` 檔案拖進視窗。
- 需要改存檔名稱、單獨限速、加代理或自訂 HTTP 標頭時，展開彈窗裡的 **「進階選項」** 就能設定。
- 下載多檔案的 BT 任務時，點開任務詳情即可自由勾選只想下載的檔案。

### 2. 讓瀏覽器自動把下載交給 FluxDL
平常在 Chrome / Edge 點下載，想直接用 FluxDL 加速？只要 30 秒配一次：
1. 打開 **「設定 → Aria2 RPC」**，點一下 **「一鍵啟用瀏覽器接管設定」**，再按 **「重啟後端」**。
2. 在瀏覽器安裝任一款 Aria2 擴充套件（例如 **Aria2 Explorer**）。
3. 把 FluxDL 畫面上顯示的 **RPC 位址** 與 **RPC 密鑰** 複製貼過去保存，之後瀏覽器下載就會自動交給 FluxDL。

### 3. 快捷限速與睡前掛機
- 追劇或開會怕頻寬被吃滿？點一下底部狀態列的 **下載／上傳速度**，就能立刻切換限速，不用切進設定頁。
- 晚上掛著下大檔案？把視窗關掉縮到右下角托盤，並在 **「設定 → 一般行為」** 開啟「全部完成後自動休眠或關機」，安心去睡就行。

---

## FluxDL 適合你嗎？

為了保持輕量與專注，我們對產品邊界有很清楚的取捨：

| ✅ 很適合你，如果你…… | ❌ 我們刻意不做這些 |
| :--- | :--- |
| 想要一款**開得快、佔用極低、畫面乾淨**的 Windows 下載工具 | 不做影音網站抓流嗅探（如 YouTube / 串流影片破解） |
| 常用 HTTP/HTTPS 多線程、批次連結、BT 或磁力下載 | 不做商業網盤專屬破解或第三方外掛市集 |
| 原本就在用 `aria2`，想要好看介面又不想被蓋掉 `aria2.conf` | 不做遠端多台 NAS / 伺服器遙控面板（專注管理本機單一 `aria2`） |
| 喜歡免安裝綠色版、無廣告、無帳號的純粹小工具 | 不收集遙測數據，目前也專心把 **Windows 10/11** 體驗做到最好 |

---

## 給開發者與專案文件

如果你想從原始碼自行編譯，或深入了解內部設計：

- **環境需求**：Windows + Rust Stable（Edition 2024）+ VS 2022 Build Tools（含 C++ 與 Windows SDK）+ `aria2c.exe`
- **常用指令**：
  ```powershell
  cargo test                                    # 執行全部自動化測試
  cargo clippy --all-targets -- -D warnings     # 靜態檢查
  cargo build --release                         # 編譯最佳化單檔（target\release\fluxdl.exe）
  .\scripts\package-release.ps1                 # 封裝 Windows 發佈壓縮包
  ```
- **專案文件**：[產品定義（PRODUCT.md）](PRODUCT.md) · [架構設計](docs/ARCHITECTURE.md) · [編碼規範](docs/CODING_GUIDE.md) · [驗收清單](docs/ACCEPTANCE.md)

<details>
<summary>查看版本更新摘要（最新：v0.2.0）</summary>

- **v0.2.0**：全彈窗支援自由拖曳與雙擊重置、自製半透明提示輸入框、單任務進階選項擴充至 15 項、強化硬體節能與減少無意義寫盤。
- **v0.1.5**：全面安全硬化（自動更新校驗、RPC 強密鑰、安全刪除防誤刪）、鍵盤與無障礙打磨、設定頁版面重整。
- **v0.1.4**：狀態列快捷限速、BT 多檔選擇性下載、工作列進度條、設定關鍵字搜尋、一鍵更新公開 Trackers 與可選 GitHub 自動更新。
- **v0.1.3**：深度記憶體優化，前景降至 ~6–10 MB、縮入托盤常駐低至 < 1 MB。
- **v0.1.0 – v0.1.2**：核心下載閉環、無損 `aria2.conf` 雙向同步、8 大分類設定、系統托盤、單實例與 Portable 綠色版支援。

完整變更紀錄請見 [GitHub Releases](https://github.com/D9521/FluxDL/releases)。
</details>

---

## 授權條款

- FluxDL 原始碼依 **[GNU GPL-3.0](LICENSE)** 開源授權釋出（基於 Slint 開源授權）。
- 發佈壓縮包中隨附的 `aria2c.exe` 來自官方 [aria2](https://github.com/aria2/aria2) 專案，依 **GPL-2.0-or-later（含 OpenSSL 例外條款）** 授權。
