# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

SimplePlayer(簡易播放器):Windows 影音播放器,Rust + libmpv(執行期載入)+ egui/eframe(glow)。單一 crate,註解、文件與預設介面都是繁體中文。

## 常用指令

```powershell
cargo clippy --all-targets -- -D warnings     # 警告視為錯誤(CI 相同,CI 加 --release --locked)
cargo test                                    # 全部單元測試(寫在各模組的 mod tests,不需要 libmpv)
cargo test tabs::tests::round_trip            # 單一測試(模組路徑)
cargo test tabs::                             # 單一模組
cargo build --release
```

- **不要執行 `cargo fmt`**:專案沒有採用 rustfmt 格式,會改動上千處。照周圍的寫法(長行、緊湊)手動排版。
- 提交訊息有 `[skip ci]` 時 GitHub 不會檢查:推送之前一定要在本機跑完測試與 clippy。兩個可以同時跑,clippy 用自己的輸出資料夾才不會互相等:`$env:CARGO_TARGET_DIR="target/clippy"`。
- `build.bat` 是完整流程:安裝工具鏈、把 libmpv / ANGLE / yt-dlp / Deno 下載到 `libs\`、編譯並組出 `dist\SimplePlayer\`。
- 執行時 exe 旁邊要有 `libmpv-2.dll`(ANGLE 的 `libEGL.dll`、`libGLESv2.dll` 沒有時改用 OpenGL)。開發時把 exe 和 `libs\*.dll` 複製到同一個資料夾;`/.run/` 已在 .gitignore。YouTube 還需要旁邊的 `yt-dlp\` 與 `deno.exe`。

### 實際執行與畫面測試

```powershell
python tools/make_media.py libs/libmpv-2.dll target/media                       # 產生測試影片 / 音樂
python tools/ui_shots.py --exe .run/SimplePlayer.exe --media target/media       # 螢幕外截圖並和本機基準比對(--only 名稱、--update)
python tools/perf.py start --media target/media 舊=<exe> 新=<exe>               # 啟動時間;load = CPU / GPU
```

端對端測試靠環境變數,不必操作真正的視窗:

- `APPDATA` / `LOCALAPPDATA` 指到暫存資料夾(**絕對路徑**,程式會切換工作目錄),才不會動到使用者的設定。`settings.json` 設 `"default_prompt": "never"`、`"app_update_check": false`。
- `SP_INDEPENDENT=1`(不和其他播放器互相轉交)、`SP_DEBUG_OFFSCREEN=1`(搭配 `win_x: -8000`)、`SP_DEBUG_LOG=1`(紀錄印到 stderr;release 版沒有主控台,要導向檔案)。
- `SP_DEBUG_NAV="動作@秒,動作@秒"` 依序執行動作,完整清單在 `src/ui.rs` 的 `debug_hooks`:`tabs`、`list`、`state` 印出狀態,`act:<keymap id>` 執行任何快捷鍵動作,`shot:<名稱>` 截圖到 `SP_SHOT_DIR`,`continue:<路徑>` 等同點首頁卡片,`restart`,`fssim:enter|exit:寬:高:秒` 在視窗內播放全螢幕轉場。**不認得的動作會被當成「上一部」**。
- `restart` 的新程式會繼承 `SP_DEBUG_NAV`,從頭再執行一次。
- 只有取得 0 號(`is_primary()`)的播放器會讀寫 `playlists.json`;有其他播放器開著,或上一個測試程式沒關,測試結果就會不同。只結束自己啟動的程序。

其他除錯開關(`SP_MPV_OPTS`、`SP_DEBUG_QUIT_SECS`、`SP_DEBUG_DUMP` 等)見 README「開發 / 除錯」。

## 架構

### 一個 `App`,分散在各模組的 `impl App`

`src/main.rs` 定義 `App`(所有狀態)、啟動流程、執行個體編號與 mpv 初始化;每個功能一個檔案,各自用 `impl App` 加方法,多半以 `use super::*` 取得共用項目。新增狀態要同時改 `struct App` 和 `App::new`,較大的功能把狀態收進自己的 struct(例如 `audio: AudioView`)。

`src/ui.rs` 的 `eframe::App` 分成兩段,放錯地方會出現只在最小化時發生的錯誤:

- `logic()`:mpv 事件、背景結果、換下一首、存檔計時。視窗最小化或被遮住時**只有這個**會執行。
- `ui()`:只有看得到時才執行的繪製。沒有事件就不重繪,需要動畫或計時的地方要自己 `request_repaint[_after]`。

耗時工作放在背景執行緒,用 mpsc channel 傳回,再由 `logic()` 裡的 `poll_*` 套用,並用 `wake` 叫醒介面。會被新操作取代的工作用世代編號(`scan_gen`、`yt_gen`、`video_gen`)丟棄過期結果。

### mpv 與繪圖

- `src/mpv.rs` 是 libmpv FFI。屬性以 `observe` 送來,`src/events.rs` 更新 `self.st`(`PState`);每幀不要同步查詢屬性。`Mpv::wait_event` 回傳值拷貝 `Option<Event>`,`RenderContext` 持有 `Arc<Mpv>` 確保釋放順序。非同步請求的編號(`features.rs` 的 `*_UD`)必須唯一,有單元測試檢查。
- mpv 畫到一張 FBO 貼圖,`video_ui()` 再把貼圖貼到畫面,介面疊在上面。
- 音樂畫面(`audioview.rs`、`musicbg.rs`)蓋住整個影片區:封面仍由 mpv 畫,靠 `video-margin-ratio-*` 縮到 `audio_layout()` 算出的方框,再從貼圖重貼到動態背景上。用於純音訊檔、「只播放聲音」與 YouTube Music(`audio_mode()`)。
- 全螢幕轉場(`fsanim.rs`、`fsoverlay.rs`)不動畫視窗大小,而是切換後在全螢幕裡縮放內容,切換瞬間用截圖遮罩蓋住。進度由 `fs_view()` 提供,影片和音樂畫面共用;在影片區畫滿版內容的新功能也要依它配置,否則轉場會直接跳過去。
- 繪圖後端(ANGLE / OpenGL)與硬體解碼的選擇在 `gfxplan.rs`。`vendor/eframe`、`vendor/glutin` 是修改過的版本,改動原因見 `docs/eframe-egl-first.md` 與 README。

### 開檔、播放清單與接續播放

- 外部輸入(命令列、IPC、拖放、貼上)一律走 `open_paths()`(`playlist.rs`):`sanitize_inputs()` 只放行一般路徑與白名單協定的網址,不可以繞過它把外部字串交給 mpv。單一檔案先播放,資料夾清單在背景掃描後補上。
- **播放中分頁**的清單是 `App` 的 `playlist` / `idx` / `yt_titles`,其他分頁存在 `tabs[i]`,切換時互換(`tabs.rs`)。讀 `tabs[play_tab]` 之前要先 `sync_play_tab()`。
- 開新檔案會取代播放中的分頁;該分頁已保存時改開新分頁(`prepare_target_tab()`),不能覆蓋使用者保存的清單。
- 接續播放不另開分頁:首頁與播放記錄走 `continue_path()`,冷啟動開啟看到一半的檔案走 `continue_on_start()`。沒保存的清單另存在 `last_playlist.json`;`restart_app()` 用 `restart-<號碼>.json` 交接所有分頁。
- 載入檔案都經過 `load_current()` → `loadfile()`(`playback.rs`),續播位置在這裡套用。下一首會預先解析並排進 mpv 清單,所以 mpv 可能自己換到下一首(`advancing`)。

### 多個播放器與資料檔

執行個體用具名 Mutex 編號,第一個關閉後由其他視窗接手(`on_promoted`)。`settings.json`、`resume.json`、`history.json`、`bookmarks.json`、`lyrics_choice.json` 可能有多個程式同時寫,採「鎖定 → 重讀 → 合併自己的變更 → 寫回」;`playlists.json` 只由第一個視窗寫。`store::with_file_lock()` 逾時回傳 `None`(不略過鎖定直接寫檔),合併寫回一律用 `store::update_file()`(或對損壞 JSON 拒絕覆寫):讀不到或鎖逾時皆傳回 `None`,不能當成空的寫回去,要留著變更下次再存。資料檔讀回時都要驗證並夾到合理範圍,新欄位要讓舊檔案能讀(`#[serde(default)]`)。

## 慣例

- 不要用 `s[..n]` 切外部來的字串(檔名、網址、字幕):切在中文字中間會 panic,而發行版是 `panic = "abort"`,整個程式直接結束。用 `s.get(..n)`、`strip_prefix` 或 `char_indices`。
- 共用的小工具在 `util.rs`(HTTP 連線 `agent()` / `http()` 只走 https、`hex`、`wide`、`no_window`…);本機引擎(llama-server、whisper-server)的啟動、閒置關閉在 `localsrv.rs`。不要在各模組另外寫一份。
- 介面文字一律中英並列:`t!("中文", "English")`、`tf!("{n} 個", "{n} items")`(`src/i18n.rs`),沒有另外的翻譯檔。
- 顏色、字級、圓角取自 `theme(ui)`,元件用 `ui_kit.rs`,規格見 `docs/design-system.md`;不要在業務程式寫死顏色(音樂視覺化背景除外)。介面動畫的時間用 `motion::secs()`,才會跟隨系統的「動畫效果」設定。
- 不要讓 egui 的字級連續變化(例如動畫中的 `FontId` 大小):每個新字級都會重新點陣化,字型圖集會長到數 GB。要動就取到 0.5 pt。
- 快捷鍵動作加在 `keymap.rs` 的動作表,設定視窗、說明與指令面板都從它產生。
- 使用者看得到的功能變更要同步更新 `README.md`(會隨發行版附上)。
- 程式內更新(`appupdate.rs`)依賴發行檔的格式:`SimplePlayer-vX.Y.Z-win64.zip`,最上層資料夾 `SimplePlayer/`,新版 exe 要支援 `--update-selftest`。
