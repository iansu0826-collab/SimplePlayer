# SimplePlayer 迴歸驗證報告（v1.5.0 介面重新設計與外觀自訂）

- 日期：2026-12-02
- 版本：`SimplePlayer v1.5.0`（基於 `feature/v1.4-network` 完整保留 v1.4 串流網路韌性實作）
- 設計規範與原型：`docs/plan-v1.5-ui.md`、`docs/design-system.md`、`docs/prototype-v1.5-ui.html`
- 測試環境：Windows 11、`rustc` / `cargo`（`stable-x86_64-pc-windows-msvc`）、`eframe` / `egui 0.37`（啟用 `accesskit`）、`libmpv-2.dll`（mpv v0.42.0）、Python 自動化端對端與視窗截圖腳本（獨立暫存 `APPDATA`、`SP_INDEPENDENT=1`、`SW_SHOWNOACTIVATE` 背景執行、透過 `egui::Context::request_screenshot` 擷取 OpenGL 視窗畫面，零桌面截圖、零搶焦點）
- 結論：**通過**（`clippy -D warnings` 0 警告、單元測試 `200 / 200` 通過、24 張多主題/多解析度視窗截圖逐張人工與自動檢視通過、新功能 R2 與既有功能 R3 迴歸全數通過；尚未於 GitHub 發佈 Release）。

---

## 1. 實作內容總覽（U0–U7）

| 階段 | 內容與設計決策 | 主要檔案 |
|------|----------------|----------|
| U0 設計規範與可互動原型 | 確立色彩語意化 Token、WCAG 對比標準、離散字級階梯、8px 間距、圓角、40+ 顆 24×24 向量圖示與元件規格；建立離線單檔 HTML 原型供預覽定案 | `docs/design-system.md`、`docs/prototype-v1.5-ui.html`、`docs/plan-v1.5-ui.md` |
| U1 主題系統與共用元件庫 | 新增 `theme.rs`（`dark` / `light` / `system` / `oled` / `hc` 五模式、8 組深淺自適應強調色 + 自訂 RGB、`wcag_luminance` / `contrast_ratio` / `auto_text_on_accent`、Windows 登錄檔 `AppsUseLightTheme` 系統主題偵測、離散字級查表、零閒置開銷 `apply`）與 `ui_kit.rs`（40+ 顆手繪向量圖示、`icon_button`、`play_button`、`primary_button` / `secondary_button` / `overlay_secondary_button` / `danger_button`、`toggle`、`segmented`、`setting_row`、`card`、`search_field`、`Toast` 10 秒復原、`dialog` / `confirm_dialog`）；全專案移除散落之 `const ACCENT` | `src/theme.rs`、`src/ui_kit.rs`、各 UI 模組 |
| U2 主播放畫面與控制列 | 視窗模式預設固定於影片下方（`window_bar = "fixed"`，可切換 `"overlay"` 自動淡出；全螢幕維持疊加）；三區資料驅動控制列 + `layout_bar` 寬度優先度自動收合進 `⋯` 更多選單（`1280px` / `640px` / `480px` 零重疊）；進度條支援細/粗軌道、已緩衝區段（`cache_duration`）與章節刻度開關；新增頂部媒體資訊列、畫面右鍵情境選單、未開檔空狀態引導卡（含最近播放續看）與可取消的載入進度卡 | `src/controls.rs`、`src/seekbar.rs`、`src/ui.rs` |
| U3 設定中心與 `Ctrl+K` 指令面板 | 偏好設定改為左側垂直圖示導覽（播放、畫面、聲音、字幕、串流與網路、外觀、快捷鍵、進階）+ 跨頁即時搜尋 + 修改項單獨「重設」按鈕；新增 `Ctrl+K` 指令面板（中英雙語模糊搜尋、最近使用優先、顯示目前綁定快捷鍵） | `src/settingswin.rs`、`src/cmdpalette.rs`、`src/keymap.rs` |
| U4 播放清單面板重構 | 預設停靠右側可拖拉寬度側欄（`playlist_pos = "right"`，可切換左側停靠或浮動視窗，影片區自動縮放）；支援拖曳排序與插入指示線、`Ctrl` / `Shift` 多選批次移除、10 秒 `Toast` 無損復原、搜尋命中高亮、向量播放三角標記（不只靠顏色） | `src/playlist.rs`、`src/tabs.rs` |
| U5 子對話框統一與引導式錯誤 | 字幕樣式、字幕同步、OpenSubtitles（新增取消搜尋）、書籤、最近播放、片段匯出、彈幕、一起看、手機遙控統一改走 `ui_kit::dialog` 與語意化 Token；播放資訊面板支援四角位置切換並置於對話框下層；錯誤視窗改為白話標題 + 原因提示 + `重試 / 下一部 / 開啟設定` 行動鈕 + 可展開並複製之技術紀錄 | `src/ui.rs`、`src/infoov.rs`、`src/opensubs.rs`、`src/substyle.rs` 等 |
| U6 外觀與操作面板編輯器 | 「外觀」分頁提供主題/強調色/圓角/不透明度、介面字型與離散字級/縮放、版面停靠切換、控制列按鈕拖曳排序與分區切換（精簡/標準/完整預設 + 即時預覽）、JSON 匯出/匯入（壞檔顯示白話錯誤不崩潰）與二次確認「重設所有外觀設定」 | `src/settingswin.rs`、`src/store.rs`、`src/main.rs` |
| U7 無障礙、鍵盤導覽與字型穩定 | `Cargo.toml` 啟用 `eframe` 之 `accesskit` feature（實測執行檔體積變化：未加 UI 改動前 `13,590,528` → `13,914,624` bytes，`accesskit` 淨增 **`+324,096` bytes / `316.5 KiB`**；最終含完整 v1.5 UI 發行版 `SimplePlayer.exe` 為 `14,498,816` bytes / `13.83 MiB`）；自繪元件補齊 `WidgetInfo` 與 `2px focus` 焦點外框；對話框開啟時釋放單鍵攔截支援 `Tab` 巡覽與 `Esc` 關閉最上層面板 | `Cargo.toml`、`src/ui_kit.rs`、`src/input.rs`、`THIRD_PARTY_NOTICES.md` |

---

## 2. 靜態檢查與單元測試（R0）

| # | 檢查項目 | 執行指令 / 方法 | 結果 |
|---|----------|-----------------|------|
| R0-1 | Rust 靜態檢查 | `cargo clippy --all-targets -- -D warnings` | **通過（0 warnings, 0 errors）** |
| R0-2 | 單元測試 | `cargo test` | **200 / 200 通過**（1 ignored 線上測試）；含新增之 WCAG 四模式×八強調色文字/覆蓋層/`Visuals::strong_text_color` 對比度驗證、`auto_text_on_accent` 全色域網格驗證、`Appearance::normalize` 防呆、`layout_bar` 窄視窗收合不超寬、`cmdpalette` 中英搜尋與最近排序、`settingswin` 跨頁搜尋、`playlist` 多選移除與 Unicode 高亮切分、`store` 舊版設定相容與外觀 JSON 匯出入驗證 |
| R0-3 | 色彩硬編碼清查 | 全專案搜尋 `\bACCENT\b` 與 `Color32::from_rgb` | **通過** — 舊 `const ACCENT` 0 殘留；`Color32::from_rgb` 僅存於 `theme.rs`、音樂動態背景演算法（`musicbg.rs`）及歌詞/SponsorBlock 預覽色票 |

---

## 3. 視窗截圖矩陣檢視（R1）

透過 `SP_DEBUG_NAV=shot:<name>`（`egui::Context::request_screenshot`）於獨立背景執行個體產出 24 張視窗畫面截圖並逐張檢視：

| 截圖檔案 | 解析度 / 縮放 | 主題模式 | 檢視重點與結果 |
|----------|---------------|----------|----------------|
| `empty_dark_1280.png` | `1280×720` (100%) | 深色 (Coral) | **通過** — 中央空狀態卡片與雙行動鈕水平置中、主播放鈕顯示 `▶`、底部固定控制列清晰 |
| `empty_light_1280.png` | `1280×720` (100%) | 淺色 (Blue) | **通過** — 底部淺色控制列對比銳利，中央影片區空狀態維持深色半透明底與高對比白字 |
| `empty_hc_1280.png` | `1280×720` (100%) | 高對比 | **通過** — 純黑底 + 純白實線邊框與高對比按鈕外框清楚易辨 |
| `playing_dock_right_dark.png` | `1280×720` (100%) | 深色 | **通過** — 右側停靠清單、頂部媒體資訊列、A-B 標記、書籤三角與音樂同步歌詞無遮擋 |
| `playing_dock_left_dark.png` | `1280×720` (100%) | 深色 | **通過** — 左側停靠清單平滑切換，右側畫面區自動對齊無黑邊錯位 |
| `playing_float_dark.png` | `1280×720` (100%) | 深色 | **通過** — 浮動清單視窗右上提供「停靠側欄」一鍵切回按鈕 |
| `playing_narrow_640.png` | `640×480` (100%) | 深色 | **通過** — 低優先度按鈕自動收合進 `⋯`（右上角亮起提示紅點），無文字擠壓 |
| `playing_ultranarrow_480.png` | `480×360` (100%) | 跟隨系統 | **通過** — 極窄視窗僅保留核心播放/時間/清單/更多/全螢幕鈕，狀態膠囊自動收合不重疊 |
| `playing_light_scale150.png` | `1280×720` (150%) | 淺色 | **通過** — `150%` 介面縮放下字體、向量圖示、停靠清單與控制列比例正確無截斷 |
| `settings_play_dark.png` | `1280×720` (100%) | 深色 | **通過** — 偏好設定 `780×540` 置中、左側垂直導覽與右側卡片排版整齊、粗體標題高對比清晰 |
| `settings_appearance_dark.png` | `1280×720` (100%) | 深色 | **通過** — 外觀分頁主題切換器、8 色強調色圓點與圓角設定清晰 |
| `settings_appearance_light.png` | `1280×720` (100%) | 淺色 | **通過** — 淺色外觀分頁與修改項「重設」按鈕顯示正常無缺字 |
| `settings_search_vol.png` | `1280×720` (100%) | 淺色 | **通過** — 跨頁搜尋「音量」即時篩出「聲音」分類與音量/響度平衡控制項 |
| `cmd_palette_sub.png` | `1280×720` (100%) | 深色 | **通過** — `Ctrl+K` 搜尋「字幕」即時列出字幕對齊、字幕樣式、翻譯與快捷鍵膠囊 |
| `playlist_toast_undo.png` | `1280×720` (100%) | 深色 | **通過** — 批次移除 2 個項目後底部顯示膠囊 Toast「已移除 2 個項目 [復原] ×」 |
| `guided_error_dialog.png` / `real_url_error_dialog.png` | `1280×720` / `1100×680` | 淺色 / 深色 | **通過** — 真實無法連線網址顯示白話標題、原因說明、`重試 / 開啟設定… / 關閉` 與 `[+] 顯示詳細訊息` |
| `bad_json_error_oled.png` | `1100×680` (100%) | OLED 純黑 | **通過** — 匯入損毀 JSON 時顯示白話錯誤對話框且原 OLED + 翡翠綠設定毫髮無傷 |
| `dialog_bookmarks.png` / `dialog_history.png` / `dialog_substyle.png` | `1100×680` (100%) | OLED 純黑 | **通過** — 各子視窗統一圓角邊框、可捲動不超出畫面、文字對比清晰 |
| `overlay_bar_info_wt.png` / `rename_ime_focus_once.png` | `1280×720` (100%) | 跟隨系統 | **通過** — 播放資訊面板位於對話框下層，不壓蓋「一起看」與「重新命名播放清單」視窗 |
| `http_stream_seekbar_buffer.png` | `1280×720` (100%) | 深色 | **通過** — HTTP 串流進度條清楚繪出珊瑚紅已播放段與淺灰已緩衝段 |

---

## 4. 新功能端對端驗證（R2）

| # | 測試項目 | 驗證結果 |
|---|----------|----------|
| U1-theme | 深色 / 淺色 / 跟隨系統 / OLED / 高對比切換與重開持久化 | **通過** — 即時生效且 `settings.json` 之 `appearance.theme` 正確保存還原 |
| U1-accent | 8 組預設強調色與自訂 `#RRGGBB` + 自動黑白前景字 | **通過** — 對比度恆 ≥ 4.58:1，淺色主題疊加層仍維持深色半透明底 |
| U2-bar / U2-hide | `1280px` → `640px` → `480px` 優先度收合；固定底部 vs 疊加自動隱藏 | **通過** — 核心按鈕必留、收合項目進入 `⋯` 更多選單；固定與疊加模式切換即時更新 `vrect` |
| U2-empty | 未開檔空狀態引導卡與載入中取消出口 | **通過** — 顯示開啟檔案/網址與最近播放續看列；解析中顯示取消按鈕 |
| U3-search / U3-palette | 偏好設定中英文跨頁搜尋；`Ctrl+K` 指令面板搜尋與執行 | **通過** — `音量`、`字幕`、`speed` 均正確命中並排序 |
| U4-dock / U4-dnd / U4-undo | 右側/左側停靠與浮動切換、項目移動排序、多選移除與 10 秒復原 | **通過** — `n=3` → 移除選取 2 項 `n=1` → 按復原無損還原回 `n=3` |
| U5-err | 無法開啟之串流網址引導式錯誤視窗 | **通過** — `http://127.0.0.1:9/cannot_open.mp4` 經重試後彈出白話引導視窗與技術明細摺疊區 |
| U6-io / U6-font | 外觀 JSON 匯出/匯入、損毀 JSON 防護、介面字型與離散字級切換 | **通過** — 匯出後切回預設再匯入完整還原 `oled + emerald + lg`；損毀 JSON 彈出白話錯誤不覆蓋現有設定 |

---

## 5. 既有功能與 v1.4 網路功能迴歸驗證（R3）

| # | 測試項目 | 驗證結果與實測數據 |
|---|----------|--------------------|
| R3-config | 舊版（無 `appearance` 欄位）`settings.json` 升級相容 | **通過** — 原有 `volume=72.0`、`stream_quality="720"`、`stream_auto_lower=true` 完整保留，外觀自動補齊預設值 |
| R3-ime (v1.3 B1) | 分頁重新命名視窗中文輸入法焦點保護 | **通過** — `[dbg] rename: focus requested` 僅於首幀觸發 **1 次**（`focus_count=1`），不每幀搶奪組字焦點 |
| R3-stream (v1.4) | 本機 HTTP 伺服器串流播放、緩衝區段顯示與錯誤退避重連 | **通過** — 正常載入播放、進度條顯示已緩衝長度、斷線重試耗盡後進入 U5 引導錯誤視窗 |
| R3-features | 音樂同步歌詞（`.lrc`）、書籤、A-B 循環、即時 EQ（`af-command`）、字幕延遲微調、旋轉/比例、睡眠定時、一起看主持、手機遙控 | **通過** — 全部除錯鉤子與狀態輸出正常運作 |
| R3-perf | 暫停閒置時重繪耗時與字型快取圖集穩定度 | **通過** — `ui()` 平均每幀僅 `0.10–0.17 ms`；暫停前後字型圖集恆定維持 `atlas=[16384, 32]` 零膨脹 |

---

## 6. 驗證與檢視過程發現並修正之問題

1. **深色背景下 `.strong()` 粗體文字變為黑字導致難以辨識**：
   - **根因**：`egui 0.37` 的 `Visuals::strong_text_color()` 直接回傳 `widgets.active.fg_stroke.color`；初版將 `widgets.active` 設為 `accent` 底配 `text_on_accent`（珊瑚紅在深色模式下對應黑字 `#000000`），導致選單與設定卡片內未額外指定顏色的 `.strong()` 標題在深色底上呈現黑字。
   - **修正**：將 `widgets.active` 改為表面懸停底色配高對比 `p.text`，並新增單元測試 `applied_visuals_strong_and_weak_text_never_low_contrast` 驗證所有主題×強調色組合下 `text_color`、`strong_text_color`、`weak_text_color` 與 `selection.stroke` 對比度恆 ≥ 4.5:1。
2. **偏好設定面板過寬與卡片內文字橫向重疊**：
   - **根因**：外層雙欄使用 `ui.horizontal_top`，而 `egui` 的 `Frame::show` 與 `ScrollArea::vertical` 會繼承父層的 `left_to_right` 水平排列方向，使導覽列與右側卡片橫向展開撐寬視窗並造成文字重疊。
   - **修正**：於左右欄明確指定 `Layout::top_down(Align::Min)`、`ScrollArea` 與 `ui_kit::card` 內部強制包覆 `ui.vertical` 並鎖定 `max_width` 自動換行。
3. **部分特殊符號在微軟正黑體下顯示缺字方框 `[]`**：
   - **修正**：移除 `↺`、`▸`、`▾`、`⋮` 等非正黑體涵蓋字元，改為清晰中文/ASCII 標記（`重設`、`[+] / [-]`、`▼`、六點向量拖曳把手）。
4. **播放資訊面板層級與 480px 極窄視窗狀態膠囊收合**：
   - **修正**：將 `info_overlay` 由 `Order::Foreground` 調為 `Order::Background` 並限制高度於影片區內，不再蓋住對話框；視窗寬度 `< 820px` 時自動隱藏控制列中段狀態文字膠囊（改由 `⋯` 選單查看），確保 `480×360` 極窄視窗零重疊。
