# SimplePlayer 1.1 實作規劃

每一項做完都會：`cargo build --release` 通過、`cargo test` 通過、實際啟動播放器驗證（用 `SP_DEBUG_*` 開關記錄結果），各自一個 commit，README 同步更新。

## 執行順序

先打地基（測試、CI、拆檔），再加功能，最後做多語系（所有字串一次抽完，包含新功能的字串）。

| 階段 | 項目 |
|---|---|
| 0 地基 | A 測試、B CI、C 拆檔 |
| 1 系統整合 | 1 媒體鍵 / SMTC、2 工作列按鈕與進度、3 迷你模式 |
| 2 畫面 | 4 旋轉 / 比例 / 裁黑邊、5 HDR 色調映射、6 去交錯 |
| 3 聲音 | 7 等化器、輸出裝置 |
| 4 清單與記錄 | 8 M3U、9 書籤、10 播放記錄視窗 |
| 5 字幕 | 11 線上搜尋字幕、12 時間軸校正 |
| 6 其他 | 13 檢查更新、14 截圖選項 / 匯出片段、15 更多網站 |
| 7 收尾 | D 多語系、E vendor eframe 上游化 |

---

## 階段 0：地基

### A. 補測試
- `store.rs`：merge-save（只寫回本視窗改過的欄位、保留他人改的欄位）、範圍檢查回到預設、BOM、超過 2MB 視為損毀、`ResumeDb` 合併與 100 筆上限。把「讀檔 → 合併 → 序列化」拆成不碰磁碟的純函式再測。
- `ipc.rs`：把訊息編碼 / 解碼（長度前綴、64MB 上限、10 萬筆上限、白名單過濾）抽成純函式來測；具名管道本身不測。
- `playlist.rs` / `scan.rs`：自然排序、同資料夾影片挑選、`sub` / `subs` / `字幕` 子資料夾字幕配對。
- 之後每個新模組都附單元測試（M3U 解析、書籤、裁黑邊判斷、字幕校正計算、版本比較、等化器濾鏡字串…）。

### B. CI（`.github/workflows/ci.yml`）
- `windows-latest`、Rust stable、`Swatinem/rust-cache`。
- 步驟：`cargo build --release`、`cargo test`、`cargo clippy`（先只顯示警告，清完後改成 `-D warnings`）。
- libmpv 是執行期載入，CI 不需要下載 DLL。
- 只建立檔案並 commit，不會自行 push。

### C. 拆檔（純搬移，不改行為）
- `ui.rs` → `input.rs`（按鍵、拖放、貼上）、`controls.rs`（控制列、選單、圖示按鈕）、`seekbar.rs`（進度條、預覽、刻度）、`playback.rs`（載入、播完、重試、串流中斷）。
- `features.rs` → `tracks.rs`（音軌 / 字幕）、`yt.rs`（網址、清單匯入、預先解析）、`quality.rs`（畫質選單、音訊濾鏡、AGC）。
- `main.rs` 只留啟動、`App` 結構與 OpenGL 橋接。
- 驗證：搬移前後 `cargo test` 結果相同、啟動播放一段影片與 YouTube 網址。

---

## 階段 1：Windows 系統整合

共用基礎：新增 `src/winhook.rs`，用 `SetWindowSubclass` 掛在主視窗上，把 `WM_APPCOMMAND`、`WM_COMMAND`（工作列按鈕）、`TaskbarButtonCreated` 轉成 channel 訊息，再喚醒 egui。

### 1. 媒體鍵與系統媒體控制面板（SMTC）
- 新增相依套件 `windows`（WinRT 綁定），`src/smtc.rs`：`ISystemMediaTransportControlsInterop::GetForWindow(hwnd)` 取得 SMTC。
- 啟用播放 / 暫停 / 上一首 / 下一首 / 停止；`ButtonPressed` 事件 → channel → `App`。
- 狀態同步：播放狀態、標題（檔名或 YouTube 標題）、時間軸（位置 / 長度，讓 Win11 面板可以拖動）。
- 縮圖：YouTube / Bilibili 用影片縮圖網址；本機檔案用縮圖執行緒取一張畫面存成暫存 PNG。
- 備援：SMTC 初始化失敗時，`WM_APPCOMMAND` 仍讓視窗在前景時的媒體鍵能用。
- 設定「進階」分頁可關閉。

### 2. 工作列縮圖按鈕與進度
- `src/taskbar.rs`：`ITaskbarList3::ThumbBarAddButtons` 加 ⏮ ⏯ ⏭；圖示在程式內用 `CreateIconIndirect` 畫出（不加圖檔），播放 / 暫停時更新。
- `SetProgressValue`：工作列圖示顯示播放進度；緩衝中用 `TBPF_INDETERMINATE`；出錯時短暫顯示紅色。
- 等收到 `TaskbarButtonCreated` 才初始化（Explorer 重啟後也會重建）。

### 3. 迷你模式
- `Ctrl+M` 或選單切換：隱藏選單與控制列、無邊框（`ViewportCommand::Decorations(false)`）、永遠最上層、縮成依影片比例的小視窗（預設寬 480，放在螢幕右下角）。
- 在畫面上拖曳移動（`StartDrag`）、拖邊角調整大小；滑鼠移入時淡入精簡控制（播放、進度、關閉迷你模式）。
- 迷你視窗的位置與大小另外記在 `Settings`；離開時還原原本的大小、位置與最上層設定；不影響現有「記住視窗」邏輯。

---

## 階段 2：畫面

### 4. 旋轉、畫面比例、裁切黑邊
- 旋轉：mpv `video-rotate`（0 / 90 / 180 / 270），`R` 鍵；`fit_size` 與縮放平移邊界改用旋轉後的寬高。
- 比例：`video-aspect-override`（原始 / 16:9 / 4:3 / 2.35:1 / 1:1 / 自訂）。
- 裁切黑邊：用縮圖執行緒的第二個 mpv 在 5 個時間點取畫面，在 Rust 端掃描每列 / 每欄亮度找出黑邊，結果用 mpv `video-crop` 套用；主播放器的硬體解碼不受影響（不在主播放器加 `cropdetect` 濾鏡）。`X` 鍵切換，也可手動輸入。
- 旋轉、裁切每個檔案重置；比例可以選「套用到全部」。放在「畫質」選單（改名為「畫面」）。

### 5. HDR 色調映射
- 「畫面」設定分頁：`tone-mapping`（自動 / BT.2390 / Hable / Mobius / Reinhard / 裁切）、`target-peak`（自動 / 100～1000 nits）、`hdr-compute-peak`（動態峰值偵測）、`tone-mapping-mode`。
- 只在 HDR 片源時生效；Tab 播放資訊顯示目前的映射方式與目標亮度。
- 說明：ANGLE / OpenGL 輸出無法做 HDR 直通，所以目標是「在 SDR 螢幕上看 HDR」。

### 6. 去交錯
- 設定：自動（`deinterlace=auto`，依影片的交錯旗標）/ 開 / 關；舊版 libmpv 不支援 `auto` 時改成依 `video-params` 判斷再開關。
- Tab 播放資訊顯示是否正在去交錯。

---

## 階段 3：聲音

### 7. 等化器與輸出裝置
- 等化器：10 段（31 Hz～16 kHz），用 `lavfi=[firequalizer]` 以 `@eq` 標籤串在現有 `af_chain`（音量平衡）之前；預設組合（關 / 人聲 / 低音加強 / 高音加強 / 電影 / 自訂），「聲音」設定分頁拉桿即時套用，另外有前級增益避免破音。
- 輸出裝置：讀 `audio-device-list`，在「音軌 / 字幕」選單與「聲音」分頁列出；觀察清單變化（插拔耳機）；選的裝置記在設定，拔掉時自動回到預設並在 OSD 提示。

---

## 階段 4：清單與記錄

### 8. 匯入 / 匯出 M3U
- `src/m3u.rs`：解析 `#EXTM3U`、`#EXTINF`（標題）、相對路徑（以清單檔所在資料夾為準）、UTF-8 / BOM / 本地編碼（`chardetng`）。
- 每個項目經過和 `playlists.json` 相同的白名單檢查（拒絕 `lavfi://` 等協定）、限制筆數與檔案大小。
- 清單視窗加「匯入 / 匯出」選單；匯出 `.m3u8`（UTF-8、YouTube 項目帶標題）。
- 從檔案總管 / 命令列 / 拖放開啟 `.m3u` / `.m3u8` 時，由播放器自己解析成新分頁，不交給 mpv 的清單解析（避免跟隨不該跟的參照）。

### 9. 書籤
- `bookmarks.json`（`%APPDATA%\SimplePlayer\`），用和 `resume.json` 相同的跨程式鎖與 merge-save；每部影片最多 200 個，備註長度有上限。
- `B` 在目前時間加書籤（彈出小輸入框寫備註，Enter 確認、Esc 只存時間）；`Shift+B` 開書籤視窗：列出、跳轉、改備註、刪除。
- 進度條上用和章節不同的顏色畫刻度，滑過時預覽顯示備註；`Ctrl+B` / `Ctrl+Shift+B` 跳到下一個 / 上一個書籤。

### 10. 播放記錄視窗
- 擴充 `ResumeDb` 項目：標題、最後播放時間、影片長度（舊檔讀回時欄位用預設值，相容）。
- `Ctrl+H` 開「最近播放」視窗：依時間排列，顯示進度百分比、搜尋、點一下開啟並續播、刪除單筆。
- 本機檔案是否還存在在背景檢查（網路磁碟不檢查，避免卡住），不存在的灰色顯示。

---

## 階段 5：字幕

### 11. 線上搜尋字幕（OpenSubtitles.com）
- 使用者自己在 OpenSubtitles.com 註冊取得 API 金鑰（免費）；金鑰用 DPAPI 加密保存（和現有 Google 金鑰同樣做法）；預設關閉。
- 本機檔案在本機計算 OpenSubtitles 雜湊（檔頭 + 檔尾各 64 KB 加檔案大小），連同從檔名整理出的片名 / 季集一起搜尋；語言順序：繁中 → 簡中 → 英。
- 搜尋結果視窗（語言、下載次數、是否符合雜湊），下載到 `%LOCALAPPDATA%\SimplePlayer\subs\` 後走現有的載入、簡轉繁與翻譯流程。
- 安全：只用 HTTPS、回應大小與逾時上限、下載的檔案只當字幕讀。說明會寫明會送出哪些資料（檔案雜湊與檔名）。

### 12. 字幕時間軸校正
- 「對齊到目前這句」：聽到台詞開始時按 `Ctrl+Shift+S`，用 mpv `sub-start` 算出需要的 `sub-delay`。
- 兩點校正：在影片前段和後段各對齊一句，解出 `sub-speed`（速度）與 `sub-delay`（偏移），修正幀率不同造成的越來越不準。
- 「字幕時間調整」視窗：±0.1 / ±0.5 / ±1 秒、重設；雙語字幕的第二條軌同步調整（`secondary-sub-delay`）。
- 可以把校正後的字幕另存成新的 `.srt`。

---

## 階段 6：其他

### 13. 檢查新版本（只檢查 libmpv）
- 播放器本身不檢查（repo 不一定公開、沒有發佈 Release）。
- libmpv：讀 `mpv-version`，比對 mpv-winbuild 最新發行版的日期；比較舊時提示，可在程式內下載（和 `get-libmpv.ps1` 一樣比對 GitHub 公布的 SHA-256），下次啟動時換上。
- 「進階」分頁：「檢查更新」按鈕、「每週自動檢查」開關。

### 14. 截圖選項與匯出片段
- 截圖：格式（PNG / JPG / WebP）、JPG 品質、是否包含字幕（mpv 的 `video` / `subtitles` 模式）、儲存資料夾。
- 匯出 A-B 區段：另外開一個 mpv 執行個體用編碼模式（`o=`、`start`、`end`）輸出 MP4（H.264 + AAC）或 GIF（`palettegen` + `paletteuse`，可選寬度與 fps）；背景執行，有進度與取消。
- 先在執行期讀 `encoder-list` 確認 libmpv 有對應的編碼器，沒有就隱藏該選項。GIF 最長 30 秒、MP4 最長 10 分鐘。

### 15. 支援更多網站
- 第一批：Twitch（VOD、剪輯、直播）、Niconico（`nicovideo.jp/watch`、`nico.ms`）。
- 修改：瀏覽器擴充功能的網址比對、`native_host.rs` 的網域白名單、網址判斷與標題 / 章節帶入；直播時隱藏不適用的功能（預先解析、SponsorBlock）。
- 把網站清單集中成一張表，之後再加網站只要改一個地方。

---

## 階段 7：收尾

### D. 多語系（繁中 / English）
- `src/i18n.rs`：中英文並列寫在使用的地方：`t!("中文", "English")`、`tf!("…{x}…", "…{x}…")`（用法同 `format!`）。兩種語言都是編譯期字串，參數由編譯器檢查，不會漏翻。（實作時改用這個方式，取代原本規劃的 `lang/en.json` 查表。）
- 常數表格裡的字串（不能用巨集）用 `i18n::tr()` 查一張小表；測試確認表格裡每個中文字串都有英文。
- 設定「視窗」分頁選語言：自動（依 Windows 顯示語言）/ 繁體中文 / English，大部分介面立即切換。舊版設定檔沒有語言欄位時維持中文。
- 不翻譯：送給翻譯模型的提示、字幕軌標題標記（程式用來辨識）、登錄檔裡的程式名稱、瀏覽器擴充功能橋接的訊息。

### E. vendor eframe 上游化
- 確認 egui / eframe 最新版是否已能指定 EGL 優先；已支援就移除 `vendor/eframe` 改用官方版本。
- 還不支援就整理出最小修改的 patch 與 PR 說明（`docs/eframe-egl-first.md`），由你決定是否送到 emilk/egui（對外發布的動作由你來做）。
