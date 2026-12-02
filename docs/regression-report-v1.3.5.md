# SimplePlayer 迴歸驗證報告(1.3.4 → 1.3.5)

- 日期:2026-12-02
- 基準版本:`main` @ `61eea71`(SimplePlayer 1.3.4)
- 實作分支:`feature/v1.4-network`
- 測試環境:Windows 11、rustc / cargo(stable-x86_64-pc-windows-msvc)、libmpv(`libs\libmpv-2.dll`,mpv v0.42.0-38-gbcde6b93c)、yt-dlp(`libs\yt-dlp`)、Deno(`libs\deno.exe`)、Python 本機限速/斷線串流測試伺服器(`throttle_server.py`,置於暫存目錄不進倉庫)
- 結論:**通過**(靜態檢查 0 警告、單元測試 187 / 187 通過、端對端新功能與迴歸情境 35 / 35 通過)。驗證過程發現 3 個邊界行為並已修正重驗通過。

---

## 1. 改動內容

| 項目 | 說明 | 主要檔案 |
|------|------|----------|
| N1 緩衝門檻與底層重連 | 網址串流開檔帶入 per-file `cache-pause-initial=yes,cache-pause-wait=2.0`,本機檔案與網路磁碟完全維持 mpv 預設(`1.0` 秒、`no`);抽出 `features::lavf_opts` 統一為全域、`ytdirect` 與 `loadfile` 帶上 `reconnect=1,reconnect_streamed=1,reconnect_on_network_error=1,reconnect_delay_max=5`(不含 `reconnect_at_eof`);實測隨附的 libmpv 0.42 對直連 http(s) 走 `curl` 後端(內建 `curl-max-retries=5` 自動帶 `Range` 續傳),HLS/DASH 子串流走 `lavf` 後端,兩者皆不會被 `ytdl_hook` 覆蓋遺失重連參數 | `src/features.rs`、`src/ytdirect.rs`、`src/playback.rs`、`src/yt.rs` |
| N2 停頓偵測與統計 | 新增 `src/netstat.rs`(`StallTracker`、`NetState`):排除開頭初始緩衝(含 `cache-pause-initial` 在首張畫面 `EV_PLAYBACK_RESTART` 後立即觸發的緩衝)與跳轉後 3 秒內的緩衝;每秒收集最近 30 秒非閒置(`!demuxer-cache-idle` 或緩衝中)下載速度移動平均、已緩衝秒數與緩衝百分比 | `src/netstat.rs`、`src/main.rs`、`src/events.rs`、`src/ui.rs` |
| N3 動態 `cache-pause-wait` | 近 60 秒停頓 ≥ 2 次調高至 5 秒、≥ 4 次調高至 10 秒(透過 `file-local-options/cache-pause-wait` 設定,不污染本機檔案);連續穩定 2 分鐘無停頓後逐步降回(10 → 5 → 2 秒);換片重置回基礎 2 秒 | `src/netstat.rs` |
| N4 卡住看門狗 | 網址串流在非暫停下連續緩衝 ≥ 15 秒且期間均速 < 1 KiB/s 時視為連線卡死,輸出 `stream stuck: buffering … -> reconnect` 並觸發退避重連 | `src/netstat.rs` |
| N5 重連退避排程 | `stream_retry` 改為具名 `StreamRetry`,上限由 2 次改為 3 次,退避等待 2 / 6 / 15 秒,60 秒視窗改由最後一次重試起算;等待期間按播放或換片自動取消排程;`on_eof`、`retry_after_open_failure`、`audio_watchdog` 與 N4 共用同一套排程與錯誤訊息 | `src/netstat.rs`、`src/playback.rs` |
| N6 自動升降畫質 | 新增設定 `stream_auto_lower`(預設 `true`)與「畫面」選單勾選框;僅作用於 yt-dlp 可跳轉串流(排除直播、本機與一般直連網址),有效畫質 = `min(stream_quality, override)` 不改寫設定檔。60 秒內停頓 ≥ 3 次或單次 ≥ 10 秒且均速 < 碼率 × 1.2 時往下降一級(最低 480p,冷卻 45 秒);穩定滿 `raise_hold`(初始 2 分鐘)、無停頓、已緩衝 ≥ 20 秒且均速 ≥ 上一級預估碼率 × 1.5(優先取 yt-dlp JSON `formats[].tbr`,次用比例表)時於播放中途逐級升回(10 秒內有章節點則等跨章重開),回升後 5 分鐘內再降級則等待時間加倍(2→4→8→15 分鐘,穩定 15 分鐘重設);換片保留覆寫;一起看主持人重開期間固定廣播目標位置避免加入者跳回 0 秒 | `src/netstat.rs`、`src/store.rs`、`src/quality.rs`、`src/playback.rs`、`src/yt.rs`、`src/together.rs` |
| N7 介面與多語系 | 控制列緩衝提示改為「緩衝中… 45%」、速度低於碼率時加「(網路較慢)」;Tab 資訊面板「串流」區塊新增本片停頓次數、緩衝門檻、畫質覆寫(如 `720p(自動降低,原 1080p)`)與回升狀態 / 未回升原因(中英文 `t!` / `tf!` 完整對應) | `src/controls.rs`、`src/infoov.rs`、`src/netstat.rs` |

---

## 2. 靜態檢查與單元測試(R0)

| # | 項目 | 方法 | 結果 |
|---|------|------|------|
| R0-1 | 靜態檢查 | `cargo clippy --all-targets -- -D warnings` | **0 warning** |
| R0-2 | 單元測試 | `cargo test` | **187 / 187 通過**(原有 173 項全過;新增 14 項:`StallTracker` 初始/seek 排除與視窗、`pause_wait_for` 升降、`StreamRetry` 退避與 60 秒視窗、畫質階梯上下限、`should_lower`、`should_raise`、`formats[].tbr` 解析與比例表、防抖動加倍與重設、網速波動時間序列收斂模擬、中英文介面文字、`lavf_opts` 跳脫、`ytdirect` 重連參數、`netfs` UNC/本機判斷、TCP 阻塞速度校正、降級後不連降) |

---

## 3. 新功能端對端驗證(R2)

所有測試均以獨立暫存 `APPDATA`、`SP_INDEPENDENT=1`、`SP_DEBUG_LOG=1`、`SP_NO_SHOTS=1` 及 `SW_SHOWNOACTIVATE` 背景視窗執行,不影響桌面焦點與使用者現有播放器。真實 YouTube 無法穩定控制外網頻寬,N6 在 YouTube 上以 `stall:<秒>` 注入停頓驗證,並另以本機限速伺服器 + `fakeyt` 驗證真實速度量測路徑(`N6-l`)。

| # | 情境 | 伺服器 / 執行設定 | 結果與實測數據 |
|---|------|-------------------|----------------|
| N1-a | 開頭緩衝 | `test_1m.mp4?rate=300` | **通過** — `mpv_init=Some("yes")`、`mpv_wait=Some(2.0)`、開頭緩衝完再播,`stalls_total=0` |
| N1-b | 連線中途切斷 | `test_4m.mp4?drop=8MB` | **通過** — 伺服器收到 `['bytes=0-', 'bytes=8388608-']` 自動續傳,未觸發 `retry_stream`,位置連續推進至 `19.97s` |
| N1-c | per-file 選項 | YouTube 清單(`ytdl_hook` + `ytdirect`) | **通過** — 兩路徑之 `file-local-options/stream-lavf-o` 均同時包含 `reconnect=1,reconnect_streamed=1,reconnect_on_network_error=1,reconnect_delay_max=5` 與 `request_size=10485760` |
| N2/N3 | 反覆停頓與動態門檻 | `test_1m.mp4?rate=85` 及完整升降週期 | **通過** — 真實限速自然停頓自動升門檻,`cache-pause-wait` 依序 `2s -> 5s -> 10s`,網速恢復穩定後逐步降回 `10s -> 5s -> 2s` |
| N2-x | seek 不算停頓 | `test_4m.mp4?rate=700`,`seek:180@3` | **通過** — 跳轉至未緩衝區後 `stalls_total=0` |
| N4 | 卡住看門狗 | `test_4m.mp4?dead=2MB` | **通過** — 緩衝滿 15 秒輸出 `stream stuck: buffering 15s, speed 0B/s -> reconnect`,重連後從原位置附近繼續播放(`pos=5.83s`) |
| N5-a | 退避重連 | `test_4m.mp4?drop=2MB&fail=403@postdrop:1..5` | **通過** — 實測三次等待間隔為 `2.1s / 6.0s / 15.0s`,第 3 次成功開啟並從原位置附近續播(`pos=5.73s`) |
| N5-b | 重試用完 | `test_4m.mp4?drop=2MB&fail=403@2..` | **通過** — 連續重試 `3/3` 次後輸出 `stream retries exhausted`,錯誤訊息正確顯示 3 次 |
| N5-c | 等待中取消 | 等待第 2 次退避期間執行 `next` | **通過** — 輸出 `stream retry cancelled`,切換至第 2 部(`idx=1/2`),未在新影片上觸發舊重連 |
| N6-a | 自動降級(注入) | YouTube `1080` 設定,`stall:4` ×3 | **通過** — 自動降為 `720p`、從原位置重開、OSD 顯示「網路不穩,暫時改用 720p」;`settings.json` 之 `stream_quality` 仍為 `"1080"` |
| N6-b | 降級冷卻間隔 | 降級後 45 秒內再注入 `stall:12` | **通過** — 冷卻期間不再重複降級(`lowers=['netstat: auto-lower 1080 -> 720']`) |
| N6-c | 畫質下限 | 設定 `480` 與 `audio` 注入 `stall:12` | **通過** — 均不觸發降級 |
| N6-d | 手動覆蓋 | 降級至 720p 後手動選 `1080` | **通過** — `ovr=None`、`eff_q=1080`,立即以 1080p 從原位置重開 |
| N6-e | 設定關閉 | `stream_auto_lower=false` 注入長停頓 | **通過** — 不觸發自動降級 |
| N6-f | 預先解析同步 | YouTube 播放清單播放中降級 | **通過** — 舊格式 prefetch 作廢並以新格式重新解析一次,未反覆重跑 |
| N6-g | 網速恢復回升(注入) | YouTube `1080` 注入降至 `720`,停止注入 | **通過** — 等待期滿且緩衝/網速達標後自動升回 `1080`、清除覆寫、OSD 顯示「已恢復原本畫質」 |
| N6-h | 多級逐級回升 | `1440` 降兩級至 `720` | **通過** — 依序逐級轉換:`1440 -> 1080 -> 720 -> 1080 -> 1440` |
| N6-i | 條件不足不回升 | (a) 期間再停頓 (b) 緩衝 < 20 秒 | **通過** — 均不回升;`netinfo` 與資訊面板正確回報 `RecentStall` 與 `LowBuffer` |
| N6-j | 防抖動加倍 | 回升後 5 分鐘視窗內再次因停頓降級 | **通過** — 記錄 `flap detected within window -> base raise_hold=240s`,等待時間由 2 分鐘加倍為 4 分鐘 |
| N6-k | 換片沿用覆寫 | 覆寫 `720` 期間切下一部 | **通過** — 下一部直接以 `q=720` 開檔,穩定達標後正常升回 `1080` |
| N6-l | 真實網速量測升降 | 本機 `/stream?rate=220` + `fakeyt`,降級後調高為 `rate=2500` | **通過** — 由真實低速自然停頓觸發 `1080 -> 720`(切換為 1 Mbps 測試檔),頻寬拉高後量得真實高速並於緩衝達標後升回 `1080`(伺服器請求序列 `['1080', '720', '720', '1080', '1080']`) |
| N7 | 介面與面板一致性 | 低速串流開啟 Tab 資訊面板 | **通過** — 緩衝百分比正常顯示(`0–100%`),面板列 `["已緩衝=0.1 秒(3%)", "下載速度=663 kbps", "停頓次數=1 次(這部)", "緩衝門檻=2 秒", "畫質覆寫=720p(自動降低,原 1080p)", "畫質回升=約 1 分 56 秒後嘗試提升"]` 與 `netinfo` 完全一致 |

---

## 4. 既有功能迴歸驗證(R3)

| # | 項目 | 方法 | 結果 |
|---|------|------|------|
| R-local | 本機檔案播放、跳轉、上下部 | 本機 MP4 雙檔清單 | **通過** — `mpv_wait=Some(1.0)`、`mpv_init=Some("no")`,無任何 `netstat` 介入 |
| R-smb | 網路磁碟(`netfs`) | `netfs::tests::unc_and_local_paths` | **通過** — UNC 路徑走 `netfs` 快取設定,`is_url_path == false` 不套用串流邏輯 |
| R-eof | 網址正常播完 | `test_short.mp4` 播至結尾 | **通過** — 不誤觸重連,正常依 `end_action="next"` 接下一部(`idx=1/2`) |
| R-403 | 中斷自動重連 | 中段觸發 HTTP 403 | **通過** — 經退避排程自動重連並從原位置附近續播 |
| R-audio | 無聲音看門狗 | `SP_DEBUG_BREAK_AUDIO=1` 開啟 YouTube 清單 | **通過** — 偵測 `audio stream not playing at 6.1 s (aid=1): reconnecting`,走 N5 退避重連恢復音訊 |
| R-yt | YouTube 一般播放 | 封裝版 `dist\SimplePlayer` 開啟 4K YouTube 與清單 | **通過** — 開啟、串流預覽縮圖、下一部預先解析均正常 |
| R-quality | 手動切換畫質 | 播放中切換 `1080` / `720` | **通過** — 從目前位置平滑重開 |
| R-wt | 一起看重開同步 | 本機雙行程(主持人 + 加入者),主持人於 40s 處觸發降級重開 | **通過** — 加入者位置維持 `[42.57, 46.57]`,未跳回 0 秒並自動重新對時 |
| R-remote | 手機遙控 | 403 退避重連期間請求 `GET /api/{token}/state` | **通過** — 回傳 HTTP 200 與完整狀態 JSON |
| R-sleep | 睡眠定時「播完這部」 | `sleepeof` 搭配中段 403 中斷後播至結尾 | **通過** — 中段斷線重連不誤觸睡眠,直到真正播完(`20238 ms`)才觸發 `sleep timer fired` |
| R-music | YouTube Music / 音樂畫面 | `music.youtube.com` 設為 `audio` 並注入停頓 | **通過** — 正常載入且 `audio` 模式不被降級 |
| R-export | 片段匯出 | 本機影片匯出 4 秒 MP4 | **通過** — 產出 726 KB 有效 MP4(`ytdl=no` 不受影響) |
| R-mem | 記憶體穩定度 | 限速串流持續播放監測 WorkingSet | **通過** — 工作集穩定在 `110.6 MB → 122.8 MB`(快取上限 `64MiB` 未變) |
| R-v1.3.x | 其他既有功能抽檢 | 書籤新增/跳轉、即時 EQ(`af-command`)、旋轉/比例、分頁保存 | **通過** — 全部正常 |

---

## 5. 驗證過程發現並修正的問題

1. **TCP 連線完全卡死在 `recv()` 時,mpv 的 `cache-speed` 會凍結在斷線前的舊高速值**:
   - **現象**:`N4`(`dead=2MB`)測試中,伺服器停止送資料但保持連線時,mpv 讀取執行緒阻塞在 `recv()`,不會重新計算 `cache-speed`(持續回報斷線前的 `~7.7 MB/s`),導致單看 `cache-speed < 1 KiB/s` 無法在 15 秒觸發看門狗。
   - **修正**:在 `paused-for-cache` 期間(解碼器已暫停消耗快取),若 `fw-bytes` 未增加,或 `demuxer-cache-duration` 未增加且原始 `cache-speed` 完全凍結未變,判定該秒實際接收速度為 `0 B/s`,並在緩衝期間透過 `request_repaint_after` 確保全螢幕控制列隱藏時仍每秒執行看門狗。修正後 `dead=2MB` 穩定於 15 秒觸發重連。
2. **`cache-pause-initial=yes` 的開頭緩衝在首張畫面 `EV_PLAYBACK_RESTART` 之後才觸發**:
   - **現象**:`N1-a` 實測發現 mpv 開檔時會先解出 `0.0s` 首張畫面送出 `EV_PLAYBACK_RESTART`,幾十毫秒後才因 `cache-pause-initial=yes` 將 `paused-for-cache` 設為 `true`,使開頭緩衝被誤算成 1 次停頓。
   - **修正**:`StallTracker` 改以 `EV_PLAYBACK_RESTART` 後播放位置實際前進超過 `0.25s`(或逾初始視窗)作為進入正式播放的基準,開頭緩衝不再誤計入停頓(`stalls_total=0`)。
3. **降級前舊畫質累積的停頓在 45 秒冷卻過後可能導致連降第 2 級**:
   - **現象**:60 秒停頓視窗長於 45 秒降級冷卻時間;若高畫質曾發生 ≥ 10 秒長停頓並降級,46 秒後新畫質即使完全順暢,舊停頓仍在 60 秒視窗內。
   - **修正**:`should_lower` 改用 `stalls_since(last_lower_at, ...)` / `max_stall_since(last_lower_at, ...)`,只統計切換到目前畫質之後新發生的停頓(本片總停頓數仍完整保留供資訊面板顯示)。

---

## 6. 關鍵日誌摘錄

```text
# N1-c: ytdl_hook 與 ytdirect 皆保留底層重連與 request_size
thumb src prop file-local-options/stream-lavf-o = Some("reconnect=1,reconnect_streamed=1,reconnect_on_network_error=1,reconnect_delay_max=5,request_size=10485760")

# N4: 卡住看門狗 15 秒偵測並重連
[ 2899.5 ms] netstat: stall #1 at 2.7s (stalls_60s=1)
[18152.4 ms] stream stuck: buffering 15s, speed 0B/s -> reconnect
[18152.5 ms] stream interrupted at 2.7/300.0 s, retry 1/3 in 2s from 0.7 s
[20214.8 ms] stream retry 1/3: loading from 0.7 s

# N5-a: 2s / 6s / 15s 退避重連
[ 3112.4 ms] stream interrupted at 3.0/300.0 s, retry 1/3 in 2s from 1.0 s
[ 5198.1 ms] stream retry 1/3: loading from 1.0 s
[ 6145.0 ms] stream interrupted at 3.0/300.0 s, retry 2/3 in 6s from 1.0 s
[12158.2 ms] stream retry 2/3: loading from 1.0 s
[13104.7 ms] stream interrupted at 3.0/300.0 s, retry 3/3 in 15s from 1.0 s
[28121.3 ms] stream retry 3/3: loading from 1.0 s

# N6-h / N6-j: 多級升降與防抖動
netstat: auto-lower 1440 -> 1080
netstat: auto-lower 1080 -> 720
netstat: auto-raise 720 -> 1080
netstat: auto-raise 1080 -> 1440
netstat: flap detected within window -> base raise_hold=240s (effective 12.0s)
```
