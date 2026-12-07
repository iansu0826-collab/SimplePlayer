# 1080p+ 優化 階段 2:介面大小與文字 — 迴歸報告

分支:`worktree-agent-af07ea43a3fc6ad8a`(基於 SimplePlayer 1.6.2)

## 變更摘要
| 項目 | 內容 | 位置 |
|---|---|---|
| 5 自動 UI 縮放 | 新增 `ui_scale_auto: Option<bool>`(預設自動)。`auto_ui_scale(phys_h, native_ppp)`:DPI ≥ 125% 維持 1.0;100% DPI 時 1440p→1.1、1800→1.25、2160+→1.5。設定視窗新增「自動」選項,手動 75–200% 仍可用;舊設定檔 `ui_scale ≠ 1.0` 視為手動,不改變原本大小;迷你模式固定 1.0 | `src/hires.rs`、`src/store.rs`、`src/settingswin.rs` |
| 6 視窗預設 / 最小大小 | 第一次啟動(尚無記錄的位置與大小)預設為工作區約 65% 並置中;最小大小為工作區約 25%(夾在 480×320 ~ 800×520)。既有使用者的視窗大小不動 | `src/hires.rs`、`src/winstate.rs` |
| 7 控制列尺寸 | 依「邏輯高度」分檔(0/1/2 → 係數 1.0/1.1/1.2),邏輯高度 = 螢幕高度 ÷ UI 縮放,所以自動縮放已放大者不會被重複放大。係數套用於按鈕熱區、播放鈕、圖示、拖曳條高度與軌道、OSD、Toast;`BarWidths::for_hit_scaled` 同步放大膠囊與滑桿寬度,`layout_bar` 照樣收合,窄視窗不溢出 | `src/theme.rs`(`Theme.scale`、`build_theme_hires`)、`src/controls.rs`、`src/seekbar.rs`、`src/ui_kit.rs` |
| 8 文字 | 高解析度檔位把字級階梯提高一檔(sm→md→lg→xl);`audioview.rs`、`together.rs` 的硬編碼字級改走 type scale。FontTweak:見「評估」 | `src/theme.rs`、`src/hires.rs`、`src/audioview.rs`、`src/together.rs` |
| 9 縮圖 | 點陣圖寬度 320–480px(`thumb_px(pixels_per_point)`),像素密度改變時重建並清快取(快取張數依圖大小遞減,≤ 約 30MB)。來源高度 ≥ 1440 時改用 `hwdec=auto-copy-safe`(只選安全硬解,複製回系統記憶體供 screenshot-raw),截圖失敗即關閉硬解回軟解 | `src/thumb.rs`、`src/events.rs`、`src/seekbar.rs` |
| 10 字幕 / 彈幕 | `sub-font-size` 以 720 高腳本座標為準,mpv 預設依視窗高度縮放,因此 4K 下比例與 1080p 相同,不需調整。彈幕在播放時由 egui 依畫面高度(÷1080)縮放繪製;ASS 匯出(測試用)新增 `to_ass_sized`,PlayRes、座標、字級、描邊依實際影片大小輸出 | `src/danmaku.rs` |

### FontTweak 評估
egui 0.37 預設啟用 hinting,在像素密度 ≥ 1.5 時差異可忽略;CJK 後備字型(msjh / msyh)的基線偏移需要在實體螢幕以放大截圖量測才有依據,目前沒有量測資料,故**不盲目調整** `y_offset_factor`,保持預設。待 4K 實機截圖確認後,可在 `build_fonts` 以 `FontData::tweak` 單行加入。

## 新增單元測試
- `hires::tests`(8):auto scale 矩陣與單調性、檔位判斷(含與自動縮放搭配不重複放大)、係數與取整、字級提檔、視窗預設 / 最小大小(1080p / 4K / 小螢幕 / 壞資料)、縮圖寬度範圍
- `theme::tests::type_scale_tiers_are_discrete_and_ascending`:字級階梯遞增、高解析度提檔、按鈕熱區放大
- `controls::tests::bar_widths_scale_with_hires_and_never_overflow`:放大後寬度、係數 1.0 與舊行為一致、各寬度下不溢出
- `store::tests::ui_scale_auto_mode_resolution`:舊設定檔相容與手動 / 自動判定
- `danmaku::tests::ass_playres_follows_video_size`:4K、直式、壞資料

## 迴歸結果
| 指令 | 結果 |
|---|---|
| `cargo test --release --locked` | 通過(231 passed, 0 failed, 1 ignored) |
| `cargo clippy --release --locked --all-targets -- -D warnings` | 通過,0 警告 |
| `cargo build --release --locked` | 通過 |

## 仍需實體螢幕驗證(合併後統一執行)
- 1080p@100%、1440p@125%、4K@150% / 200%、4K@100% 以 `SP_SHOT_DIR` 截圖:控制列、設定視窗、播放清單、mini mode 無截斷 / 重疊;自動縮放值是否符合預期(`monitor_size`、`native_pixels_per_point` 在各 DPI 下的實際回報值)
- 第一次啟動(清除設定檔)的視窗大小與置中;多螢幕之間拖曳時自動縮放 / 檔位切換是否順暢
- 縮圖:4K 來源 `auto-copy-safe` 是否真的更快、`video-params/h` 在載入後是否已可讀(讀不到時維持軟解,不影響功能);320–480px 清晰度
- CJK 字型基線(FontTweak)與 4K 字級可讀性
