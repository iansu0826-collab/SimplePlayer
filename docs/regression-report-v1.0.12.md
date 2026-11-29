# SimplePlayer 迴歸驗證報告(1.0.11 → 1.0.12)

- 日期:2026-11-30
- 基準版本:GitHub `main` @ `3e7e6fe`(SimplePlayer 1.0.11,本機與 `origin/main` 同步,無差異)
- 測試環境:Windows 11 Pro 26300、16 執行緒 CPU、rustc / cargo 1.100.0(stable-x86_64-pc-windows-msvc)、Node.js(擴充功能腳本測試)
- 結論:**通過**。發現 2 個問題並已修正(1 個功能缺陷、1 個檔案編碼損毀),另將 release 編譯改為多核心設定。

## 1. 測試範圍與結果

| # | 項目 | 方法 | 結果 |
|---|------|------|------|
| 1 | 單元測試 | `cargo test`(12 個模組) | 1.0.11:57/57 通過;1.0.12:59/59 通過(新增 2 項) |
| 2 | 靜態檢查 | `cargo clippy --all-targets` | 0 error;47 個 warning 都是風格 / 已棄用 API / 測試專用函式,沒有邏輯錯誤 |
| 3 | 擴充功能語法 | `node --check` 4 個 JS、解析 `manifest.json` | 通過 |
| 4 | 擴充功能 ID | 由 `manifest.json` 的 `key` 計算 SHA-256 → ID | `dijopmjppfpaaplmhegipncbblloejph`,與 `native_host.rs` 的 `EXT_ID` 一致 |
| 5 | 網址比對 `url_match.js` | 19 組網址(YouTube watch / youtu.be / shorts / playlist / Music / redirect、Bilibili BV / av / 番劇 / 稍後再看 / 直播 / b23.tv、惡意網址) | 正常網址都正確清理(移除 `si`、`spm` 等追蹤參數,保留 `t`、`p`、`list`);自訂 port、非白名單網域、`javascript:`、頻道頁都拒絕 |
| 6 | Native Messaging 橋接 | 以 Node 依 Chrome 協定(4-byte 長度 + JSON)直接驅動 `SimplePlayer.exe` | `ping` 回報版本;非白名單網域、`file://`、`user@host` 偽裝、未知操作、壞 JSON 都回傳錯誤;超大長度 frame 與空 stdin 安全結束、不當機 |
| 7 | 字幕(1.0.11 修正項目)端對端 | 產生兩部測試影片 + SRT,用 `SP_DEBUG_NAV` 腳本操作,`SP_DEBUG_SUBTEXT` 記錄畫面字幕;以 `APPDATA` 指向暫存資料夾,不影響使用者設定 | 手動關閉字幕後保持關閉(含之後跳轉);下一部影片會重新自動選字幕;`V` 顯示 / 隱藏正常 |
| 8 | 瀏覽器連結自動更新路徑 | 讓登錄指向不存在的執行檔後啟動 | 1.0.12:會改登錄為目前這份;登錄的那份還在時不改(見問題 1) |
| 9 | 打包版 | `dist\SimplePlayer\SimplePlayer.exe` 播放測試影片、`SP_DEBUG_QUIT_SECS` 自動結束 | 236 ms 出第一個畫面,正常結束 |

## 2. 發現的問題

### 問題 1:啟動任何一份播放器都會搶走瀏覽器連結 / 檔案關聯(已修正)

- 現象:`native_host::refresh_if_registered()` 只要目前執行檔路徑和登錄的不同就重新登錄。電腦上同時有兩份播放器時(例如安裝版 `D:\Tools\...` 與可攜版或開發版),啟動任何一份都會默默把 Chrome / Edge 擴充功能的連結改指向它;那份被刪掉之後,擴充功能就會顯示「無法連線」。
- 重現:本次驗證中執行開發版 `target\release\simpleplayer.exe` 後,使用者原本指向安裝版的 `com.simpleplayer.bridge.json` 被改寫成開發版路徑(已還原)。
- `assoc::refresh_if_registered()`(設為預設播放器的檔案關聯)有相同寫法。
- 修正:新增 `assoc::exe_from_command()` 與 `assoc::registered_exe_gone()`,兩邊都改成**只在原本登錄的執行檔已經不存在(被搬走或刪除)時**才改登錄為目前這份;舊版缺少 `MultiSelectModel` 的登錄只由登錄的那份程式自己補上。要改用另一份時,在設定按「重新註冊連結」或「設為預設播放器」。
- 測試:`assoc::tests::parses_exe_from_open_command`、`assoc::tests::only_takes_over_when_registered_exe_is_gone`,加上實際執行兩種情況(登錄的那份還在 → 不改;不存在 → 改登錄)。

### 問題 2:`Cargo.toml` 中文註解編碼損毀(已修正)

- 兩行中文註解(`alloc-stats` 功能說明、`vendor/eframe` 修補原因)在某次存檔時被錯誤轉碼,部分位元組變成 `?`,內容無法還原。至少 1.0.7 起就是這樣,不影響編譯。
- 修正:依程式碼(`main.rs` 的 alloc-stats、`vendor/eframe` 的 EGL 優先修改)重寫為正確的 UTF-8 註解。

### 檢查過、沒有問題的項目

- 1.0.11 的字幕修正(`sub_user_off`、`sub_needs_reload`、`secondary-sub-visibility`、FILE_LOADED 前送達的 track-list):所有選字幕的路徑(選單、`J` 循環、載入字幕檔、自動選擇、背景翻譯)都會正確設定或檢查 `sub_user_off`,沒有發現使用者主動選字幕卻被擋掉的情況。
- `native_host.rs`:網址白名單同時檢查 scheme、host、`@`、port,且再經過 `features::is_url`;由 Chrome 的 Job Object 啟動播放器時會先嘗試脫離,失敗再退回一般方式。
- 剩下的 clippy 警告(egui `Id::new` 已棄用、`div_ceil`、只在測試中用到的 `danmaku::to_ass` 等)都不影響行為,本版不改,以免擴大變更範圍。

## 3. 編譯效率

參考資料提到的方法中,適用本專案的是平行 codegen 與更快的連結器(sccache 用於多專案 / CI 共用快取,Cranelift 只在 nightly 且只適合 debug 版,沒有採用)。rustc 與 LLVM 沒有 GPU 編譯功能,顯示卡對編譯沒有幫助。

| 設定 | 改一個檔案後重新編譯 release | 執行檔大小 |
|------|------------------------------|------------|
| 1.0.11:`lto = "fat"`、`codegen-units = 1`、`link.exe` | 1 分 50 秒 | 10.6 MB |
| `lto = "fat"`、`codegen-units = 16`、`rust-lld` | 比上一列更慢(fat LTO 仍是單核心合併) | 10.8 MB |
| **1.0.12:`lto = "thin"`、`codegen-units = 16`、`rust-lld`** | **約 30 秒(約 3.6 倍)** | 11.8 MB |

- 第一次完整編譯(含全部相依套件):約 1 分 25 秒。
- Cargo 預設已使用全部 16 個執行緒(`-j 16`)。
- 設定位置:`Cargo.toml` 的 `[profile.release]`、`.cargo/config.toml`(`rust-lld`)。

## 4. 本版變更檔案

- `src/assoc.rs`、`src/native_host.rs`:問題 1 的修正與測試
- `Cargo.toml`:版本 1.0.12、編譯設定、修好損毀的註解
- `.cargo/config.toml`(新增):`rust-lld` 連結器
- `README.md`:編譯加速說明、自動更新登錄的新規則、測試開關
- `docs/regression-report-v1.0.12.md`:本報告
