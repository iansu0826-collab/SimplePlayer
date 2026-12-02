# SimplePlayer v1.4.0 — 弱網路 / 不穩定連線的串流強化:計畫與迴歸驗證

> 在新的工作階段執行時:請讀這份文件,照「實作項目 N1 → N6 → 驗證 → 發佈」的順序做。
> 開始前先建立分支 `feature/v1.4-network`(目前 `main` 在 `2b372ed`,工作樹乾淨)。
> 本文件只是計畫,**尚未實作任何程式碼**。

## 背景:目前的行為

| 項目 | 現況 | 位置 |
|---|---|---|
| 緩衝大小 | `demuxer-max-bytes=64MiB`、`demuxer-max-back-bytes=24MiB`;其他快取選項都用 mpv 預設 | `src/main.rs:878-879` |
| 緩衝不足 | mpv 預設:暫停,補到約 1 秒(`cache-pause-wait=1`)就繼續 → 網路差時會一直「播一下、停一下」 | — |
| 緩衝顯示 | `paused-for-cache` → `st.buffering`,控制列顯示「緩衝中…」(沒有百分比 / 速度) | `src/events.rs:193`、`src/controls.rs:74` |
| 資訊面板 | 已緩衝秒數(`demuxer-cache-duration`)、速度(`cache-speed`) | `src/infoov.rs:189-196` |
| 逾時 | `network-timeout=30` | `src/features.rs:379` |
| 中斷重連 | 網址播放在離結尾 3 秒以上就 EOF → 從「目前位置 − 2 秒」重新解析網址、立刻重開;60 秒內最多 2 次;開檔失敗也算同一次中斷 | `src/playback.rs:349-469` |
| 無聲音看門狗 | 畫面前進 2 秒以上但 `audio-pts` 沒有值 → `retry_stream()` | `src/playback.rs:411-432`(每秒由 `src/ui.rs:541` 呼叫) |
| 畫質 | 使用者選的上限固定不變(`settings.stream_quality`,預設 1080),播放中不會依網速調整;改設定時從目前位置重開 | `src/features.rs:261`、`src/quality.rs:152-225`、`src/store.rs:85,287,532` |
| YouTube 請求 | 每次請求 10 MiB(`request_size` / `curl-max-request-size`),每部的 `stream-lavf-o` 是 per-file 設定 | `src/ytdirect.rs:34,221` |
| 預先解析 | 下一部先用 yt-dlp 解析;`Prefetch.format` 和目前的 `ytdl_fmt()` 不同就不使用 | `src/yt.rs:185,252,289` |

主要缺口:
1. 頻繁的短暫停頓(緩衝門檻太低)。
2. 連線短暫中斷時,底層 HTTP 不會自己重連,要等到 EOF 才整部重開(重新跑 yt-dlp,至少好幾秒)。
3. 卡在緩衝中但沒有 EOF(下載速度≈0)時,只能等 30 秒逾時。
4. 重連是「立刻」重試,網路剛斷時兩次重試會在幾秒內用完。
5. 網速長期不足以撐住目前畫質時,不會自動降畫質;網速恢復後也沒有機制回到原畫質。
6. 使用者看不到緩衝進度與原因。

## 設計原則
- **本機檔案、網路磁碟(SMB / `netfs`)的行為完全不變**:新邏輯只在 `is_url_path(cur_path)` 為真時作用。
- 自動降畫質是**這次執行期間的暫時覆寫**,不寫進 `settings.stream_quality`;使用者手動選畫質時清除覆寫。
- 判斷邏輯寫成不依賴 mpv 的純函式 / 小型 struct,方便單元測試。
- 所有門檻集中成常數(`src/netstat.rs` 開頭),註解寫明理由。
- 每個決策都輸出 `dbg_t(...)`,方便 e2e 用 log 驗證。

## 實作項目

### N1. 緩衝門檻與底層自動重連(低風險,先做)
檔案:`src/main.rs:860-883`、`src/features.rs:363-380`、`src/ytdirect.rs:221`

- `cache-pause-wait`:基礎值從預設 1 秒改為 **2 秒**(緩衝補到 2 秒才繼續,減少頻繁停頓)。N3 會依停頓次數動態調高。
- `cache-pause-initial=yes`:網路串流開頭先緩衝到門檻再開始播,避免一開始就馬上停。開檔前依 `is_url_path` 以 per-file(`file-local-options`)或在 `loadfile` 選項中設定,避免影響本機檔案。
- 底層 HTTP 自動重連(ffmpeg 的 http 協定):`stream-lavf-o` 加上 `reconnect=1,reconnect_streamed=1,reconnect_on_network_error=1,reconnect_delay_max=5`。
  - **不加** `reconnect_at_eof`(直播 / 真的播完時會誤判成要重連)。
  - **注意**:`ytdirect.rs:221` 以 per-file 設定 `stream-lavf-o=request_size=…`,會**整個覆蓋**全域值 → 抽出共用函式 `features::lavf_opts(extra: &[(&str,&str)]) -> String`,全域與 per-file 都用它組字串,確保兩者都帶重連參數。
  - **實作前先確認**:(a) ytdl hook 自己是否也設定 per-file `stream-lavf-o`(看 `stream-open-filename` 後的 `file-local-options/stream-lavf-o`,`playback.rs:118` 的 debug 輸出已會印);(b) `curl-max-request-size` 表示這份 libmpv 可能有 curl 串流後端 — 確認 https 實際走 lavf 還是 curl,若是 curl,找對應的重連選項,或註明只對 lavf 生效。用 N0 的測試伺服器在連線中途切斷來實測。
- `network-timeout` 維持 30 秒(N4 的看門狗會更早處理「完全沒資料」)。
- `demuxer-max-bytes` / `back-bytes` 不變(記憶體考量)。

### N2. 停頓偵測與統計(新檔 `src/netstat.rs`)
- `struct StallTracker`:記錄每次緩衝停頓的開始 / 結束時間、當時位置。
  - **排除**:開檔後第一次 `EV_PLAYBACK_RESTART` 之前的初始緩衝、seek 後 3 秒內的緩衝(跳到未緩衝區本來就要等;在 `ui.rs:156 seek_abs` 與鍵盤 / 進度條 seek 處記下 `last_seek_at`)。
  - 方法:`on_buffering(bool, now, pos)`、`stalls_in(window) -> usize`、`stalled_for(now) -> Option<Duration>`、`reset()`(換片時)。
- 在 `events.rs:193` 更新 `st.buffering` 的同時呼叫 tracker;換片時在 `playback.rs` 開檔重置處(`:35-48`)一併 reset。
- 每秒 tick(`ui.rs:541` 旁)讀 `cache-speed`、`demuxer-cache-duration`、`cache-buffering-state`,存進 `App.net`(最近 30 秒速度的移動平均)。

### N3. 動態調整 `cache-pause-wait`
- 60 秒內停頓 ≥ 2 次 → 調高為 5 秒;≥ 4 次 → 10 秒(上限)。
- 連續 2 分鐘沒有停頓 → 一步一步降回基礎 2 秒。
- 換片時回到基礎值。純函式 `pause_wait_for(stalls_60s, current, stable_for) -> f64`,單元測試。
- 只在網路串流時設定;本機檔案保持 mpv 預設值。

### N4. 卡住看門狗(緩衝中但沒有資料)
- 在每秒 tick 檢查:網路串流、`st.buffering` 持續 ≥ 15 秒、且這段期間 `cache-speed` 平均 < 1 KiB/s → 視為卡住,呼叫 `retry_stream()`(重新解析網址;googlevideo 網址被限速 / 失效時有效)。
- 與 `audio_watchdog` 一樣,使用者暫停時不觸發。
- `dbg_t("stream stuck: buffering {s}s, speed {b}/s → reconnect")`。

### N5. 重連加上退避等待
檔案:`src/playback.rs:440-469`
- 目前 `retry_stream()` 立刻 `loadfile`。改成:第 1 次等 2 秒、第 2 次等 6 秒、新增第 3 次等 15 秒(`MAX_RETRIES` 2 → 3)。
- 實作:`stream_retry` 改成具名 struct `StreamRetry { path, count, first_at, pos, due: Option<Instant> }`;`retry_stream()` 只排程(設定 `due`、顯示 OSD「串流中斷,{n} 秒後重新連線…(n/3)」),每秒 tick 到時才 `loadfile`。等待期間使用者按播放 / 換片 / 關閉 → 取消排程。
- 「60 秒內算同一次中斷」的視窗改為從**最後一次**重試算起(配合較長的退避)。
- `on_eof` / `retry_after_open_failure` / `audio_watchdog` / N4 共用這套排程,行為一致。
- 錯誤訊息文字由「2 次」改為依常數產生。

### N6. 自動調整畫質:網路不穩時降低、恢復時升回原設定(可在設定關閉)
檔案:`src/netstat.rs`、`src/playback.rs:508-511 ytdl_fmt`、`src/quality.rs`、`src/store.rs`
- 新設定 `stream_auto_lower: bool`(預設 `true`,`#[serde(default)]`),UI 放在「畫面 → 串流畫質」選單下方:「依網路狀況自動調整畫質(不會超過上面選的畫質)」。
- `App.quality_override: Option<String>`(只在記憶體)。`ytdl_fmt()` 改用 `effective_quality() = min(settings.stream_quality, override)`。
  - 因為 `Prefetch.format` 比對的是 `ytdl_fmt()`,覆寫後舊的預先解析會自動作廢(`yt.rs:185` 也會取消舊的)— 確認不會一直反覆重新解析。
- **降級條件**(純函式 `should_lower(stats, now) -> bool`,單元測試):
  - 只適用 yt-dlp 處理的串流(YouTube / Bilibili 等),且有效畫質不是 `audio`、高於 `480`;
  - 60 秒內停頓 ≥ 3 次,或單次停頓 ≥ 10 秒;
  - 且最近 30 秒平均 `cache-speed` < 目前碼率 × 1.2(碼率取 `video-bitrate + audio-bitrate`,讀不到時只用停頓條件)。
- **動作**:往下降一級(best→2160→1440→1080→720→480),從目前位置 −2 秒重開(沿用 `apply_stream_quality` 的重開流程,抽成 `reload_stream_at(pos)`);OSD「網路不穩,暫時改用 720p」。同一部影片兩次降級至少間隔 45 秒。
- **網速恢復時自動回升**(目標:最後回到使用者設定的畫質):
  - 條件(純函式 `should_raise(stats, now) -> bool`,單元測試),全部成立才回升:
    - 目前有覆寫(有效畫質 < `settings.stream_quality`);
    - 距離上次降級 / 回升 ≥ `raise_hold`(初始 **2 分鐘**,見防抖動);
    - 這段期間**沒有停頓**;
    - 最近 30 秒平均 `cache-speed` ≥ **上一級的預估碼率 × 1.5**。上一級碼率的估法:優先用 yt-dlp 解析結果(info JSON 的 `formats[].tbr`;`ytdirect` / prefetch 已讀過這份 JSON,解析時順便記下各畫質的最大 `tbr`);拿不到時用目前碼率 × 比例表估算(480→720 ×2、720→1080 ×2、1080→1440 ×1.8、1440→2160 ×2.2、2160→best ×1.2);
    - 已緩衝(`demuxer-cache-duration`)≥ **20 秒** — 緩衝夠,重開時才不會卡太久。
  - 動作:**播放中途**往上升一級(每次只升一級,直到回到使用者設定),從目前位置重開(同降級的 `reload_stream_at(pos)`);OSD「網路已恢復,畫質提升為 1080p」。到達使用者設定時清除覆寫,OSD「已恢復原本畫質」。
  - 盡量不打斷觀看:符合條件時,若接下來 10 秒內有章節切換點或使用者剛好暫停,就在那時重開;否則直接重開(重開期間畫面停在原位置,通常 1–3 秒)。
  - **防抖動**:回升後 5 分鐘內又因停頓降級 → 下次回升要等的時間加倍(2 → 4 → 8 分鐘,最多 15 分鐘);連續穩定 15 分鐘後重設為 2 分鐘。避免網速剛好卡在兩級之間時一直來回切換。
  - 換到下一部時:沿用目前的有效畫質開檔(不會因換片就突然升回最高又馬上卡住),回升條件照樣繼續計算。
  - 使用者手動選畫質、關閉此設定 → 立即清除覆寫。
- **不處理**:一般 HLS / 直播網址(非 yt-dlp)。可選的後續:用 mpv `hls-bitrate` 限制 HLS 變體 — 這次不做,列為後續。
- 一起看(Watch Together):**加入者**的播放器是跟隨主持人,降級重開後要能重新對時(見驗證 R-WT);主持人降級時,重開期間廣播的狀態不應讓加入者跳到 0 秒。

### N7. 介面
- 控制列「緩衝中…」改為「緩衝中… 45%」(`cache-buffering-state`),速度 < 碼率時加上「網路較慢」。`controls.rs:74`。
- 資訊面板 `infoov.rs:189-196` 加:停頓次數(這部)、目前 `cache-pause-wait`、畫質覆寫(如「720p(自動降低,原 1080p)」),以及回升狀態(如「約 1 分 20 秒後嘗試提升」或未回升原因:速度不足 / 緩衝不足 / 最近有停頓)。
- 新增 i18n 字串(`t!` / `tf!`,中英文都要)。

## 單元測試(`cargo test`)
- `StallTracker`:初始緩衝與 seek 後緩衝不計入;60 秒滑動視窗;`stalled_for`。
- `pause_wait_for`:升 / 降 / 上限 / 換片重置。
- `should_lower`:各門檻邊界、`audio` / `480` 不再降、碼率未知時的行為、兩次降級間隔。
- `should_raise`:無覆寫時不升;等待時間未到、期間有停頓、速度不足、緩衝 < 20 秒各自不升;全部成立才升;升到使用者設定後清除覆寫。
- 上一級碼率估算:有 `formats[].tbr` 時用實際值,沒有時用比例表;解析 info JSON 的單元測試(用範例 JSON)。
- 防抖動:回升後 5 分鐘內降級 → 等待時間 2 → 4 → 8 → 最多 15 分鐘;穩定 15 分鐘重設。
- 模擬一段「網速時好時壞」的時間序列跑決策迴圈:切換次數有上限、最後停在網速撐得住的最高一級、網速完全恢復後回到使用者設定。
- `effective_quality` / `lower_one(q)` / `raise_one(q, cap)`:不超過使用者設定的上限。
- `lavf_opts`:全域與 per-file 都含重連參數、`request_size` 正確、mpv 跳脫正確(含逗號)。
- 退避排程:次數、等待時間、取消、60 秒視窗。
- 既有測試全部通過(`ud_tests` 等)。

## 迴歸驗證

### R0. 靜態檢查
1. `cargo clippy --all-targets -- -D warnings`
2. `cargo test`
(CI 目前只能手動觸發,以本機結果為準。)

### R1. 測試環境:可控制網速的本機 HTTP 伺服器(新寫,放在 scratchpad,不進 repo)
- 這台沒有 ffmpeg:沿用既有做法,用 Python ctypes 驅動 libmpv 編碼器產生測試影片(`av://lavfi:testsrc2` + `sine`,5 分鐘、約 4 Mbps、MP4 faststart),另外產生 1 Mbps 版本。
- `throttle_server.py`(`http.server` + `Range` 支援),以查詢參數控制情境:
  - `rate=<KiB/s>`:限速
  - `stall=<秒>@<位元組>`:傳到某處暫停 N 秒
  - `drop=<位元組>`:傳到某處直接切斷連線(測 N1 底層重連)
  - `fail=403@<次數>`:第 N 次請求回 403(測 `retry_stream` / 退避)
  - `dead=<位元組>`:傳到某處後保持連線但不再送資料(測 N4)
  - 每個請求記錄 `Range` 與時間,供斷言。
- 執行程式:release exe、**絕對路徑**的暫存 `APPDATA`、`SP_INDEPENDENT=1`、`SP_DEBUG_LOG`、`SP_NO_SHOTS=1`(使用者可能正在用這台電腦,不截圖、不切全螢幕),以 stderr / log 斷言。結束時只關路徑含 `SimplePlayer-rs` 的程序。
- 需要的新除錯鉤子(`SP_DEBUG_NAV`,`ui.rs:902` 一帶):`netinfo`(印出 tracker 統計、`cache-pause-wait`、有效畫質、覆寫)、`stall:<秒>`(注入一次假停頓,用來測 N6 的決策而不需要真的限速 YouTube)、`seek:<秒>`(若還沒有)、`nettime:<倍數>`(把 N6 的等待時間縮短,例如 2 分鐘 → 12 秒,讓回升測試不用等太久;只在 `SP_DEBUG_NAV` 存在時生效)、`fakeyt`(讓本機測試網址當作 yt-dlp 串流套用 N6,畫質切換改成在兩個不同碼率的測試檔之間切換)。

### R2. 新功能情境

| # | 情境 | 伺服器設定 | 預期(log / 屬性) |
|---|---|---|---|
| N1-a | 開頭緩衝 | `rate=300` | 第一次 `playback-restart` 前已緩衝 ≥ 2 秒;不計入停頓 |
| N1-b | 連線中途切斷 | `drop=8MB` | 伺服器收到同一檔案第二個 `Range` 請求;**沒有**觸發 `retry_stream`;播放位置連續 |
| N1-c | per-file 選項 | YouTube 直接開啟(`ytdirect`) | debug 印出的 `file-local-options/stream-lavf-o` 同時含 `request_size` 與 `reconnect` |
| N2/N3 | 反覆停頓 | `rate` 略低於碼率 | 停頓次數正確;`cache-pause-wait` 依序 2 → 5 → 10;恢復正常速度 2 分鐘後降回 |
| N2-x | seek 不算停頓 | 正常速度,`seek` 到未緩衝區 | tracker 停頓數 = 0 |
| N4 | 卡住 | `dead=6MB` | 約 15 秒後 log `stream stuck … reconnect`,從中斷位置附近重開成功 |
| N5-a | 退避 | `fail=403@2,3,4` | 重試間隔約 2 / 6 / 15 秒;第 3 次成功後從原位置繼續 |
| N5-b | 重試用完 | 一直 403 | 3 次後顯示錯誤(清單中的 YouTube 則跳下一部);訊息次數正確 |
| N5-c | 等待中取消 | 等待第 2 次時按「下一部」 | 排程取消,不會在新影片上執行舊的重連 |
| N6-a | 自動降級(注入) | YouTube,`stall:4` ×3 | 降一級、從原位置附近重開、OSD 顯示;`settings.json` 的 `stream_quality` **未變** |
| N6-b | 降級間隔 | 45 秒內再注入 | 不再降級 |
| N6-c | 下限 | 有效畫質 480 / `audio` | 不降級 |
| N6-d | 手動覆蓋 | 降級後在選單選 1080 | 覆寫清除、以 1080 重開 |
| N6-e | 設定關閉 | `stream_auto_lower=false` | 注入停頓也不降級 |
| N6-f | 預先解析 | 清單播放中降級 | 舊格式的 prefetch 被取消並以新格式重新解析一次,不會反覆 |
| N6-g | 恢復後回升(注入) | YouTube 1080 設定,注入降到 720,之後不再注入 | 約 2 分鐘(且速度、緩衝條件成立)後升回 1080、從原位置附近重開、覆寫清除、OSD「已恢復原本畫質」 |
| N6-h | 多級回升 | 設定 1440,注入降兩級到 720 | 一次升一級:720 → 1080 → 1440,每次間隔 ≥ 2 分鐘 |
| N6-i | 條件不足不升 | 降級後:(a) 再注入一次停頓 (b) 用 `netinfo` 確認緩衝 < 20 秒時 | 都不回升;`netinfo` 印出未回升原因 |
| N6-j | 防抖動 | 回升後 5 分鐘內再注入停頓使其降級 | 下次回升等待時間變 4 分鐘;log 可見 |
| N6-k | 換片沿用 | 覆寫中換下一部 | 以覆寫畫質開檔;條件成立後照常回升 |
| N6-l | 真實網速恢復(本機) | 測試伺服器 `rate` 先低後高,搭配除錯鉤子 `fakeyt` 讓本機網址走 N6 判斷 | 降級後網速恢復 → 回升;驗證速度量測路徑(不只注入) |
| N7 | 介面 | `rate` 低 | `netinfo` 與資訊面板的值一致;緩衝百分比 0–100 |

### R3. 既有功能迴歸(必須與 v1.3.2 相同)

| # | 項目 | 方法 | 預期 |
|---|---|---|---|
| R-local | 本機檔案播放、seek、上 / 下一部 | 產生的測試影片 | `cache-pause-wait` 等仍是 mpv 預設;沒有任何 N2–N6 log |
| R-smb | 網路磁碟檔案(`netfs`) | 若有可用分享;否則以 `is_network` 單元測試覆蓋 | 不套用串流邏輯 |
| R-eof | 網址正常播完 | 正常速度播到結尾 | 不觸發重連,依 `end_action` 接下一部 / 停止 / 循環 |
| R-403 | 舊的中斷重連路徑 | `fail=403` 在中段 | 仍能自動重連(現在加上退避) |
| R-audio | 無聲音看門狗 | 只有畫面有資料的情境(或既有測試方式) | 仍觸發重連,走 N5 排程 |
| R-yt | YouTube 一般播放 | 封裝版 `dist\SimplePlayer`(要有 yt-dlp) | 開啟、字幕、縮圖、SponsorBlock、下一部預先解析都正常 |
| R-quality | 手動切換畫質 | 選單切 1080 → 720 | 從目前位置重開(行為同 `apply_stream_quality`) |
| R-wt | 一起看 | 本機兩個程序(主持人 + 加入者),主持人播放本機 HTTP 網址並注入降級 / 403 | 重開後加入者重新對時,沒有跳回 0 秒 |
| R-remote | 手機遙控 | `curl /api/{token}/state` | 緩衝 / 重連期間 state 正常回應,沒有錯誤 |
| R-sleep | 睡眠定時「播完這部」 | 網址播放中設定 | 串流中斷不會被當成「播完」而觸發睡眠 |
| R-music | 音樂畫面 / YouTube Music | 開一首 YouTube Music | 歌詞、背景正常;`audio` 畫質不被降級 |
| R-export | 匯出 | 本機檔案匯出 | 不受影響(`ytdl=no`) |
| R-mem | 記憶體 | 低速串流播 10 分鐘 | 工作集與 v1.3.2 相近(緩衝上限沒變) |

再對照 `docs/regression-report-v1.3.1.md` 的檢查清單跑一次其他未改到的區域。

### R4. 報告
寫 `docs/regression-report-v1.4.0.md`(格式同之前的報告:編號、項目、方法、結果),附伺服器設定與 log 摘錄。真實 YouTube 無法穩定限速,N6 以注入驗證,並在報告註明。

## 發佈(照既有流程)
Cargo.toml 改為 1.4.0 → `cargo build --release` → 依 build.bat 重建 `dist\SimplePlayer`(exe 改名 SimplePlayer.exe + `libs\` 的 libmpv / ANGLE / deno / yt-dlp、README、browser-extension)→ `Compress-Archive` 成 `dist\SimplePlayer-v1.4.0-win64.zip` → `dist\release-notes-v1.4.0.md`(中英文)→ commit、fast-forward 合併到 `main`、tag `v1.4.0`、push、`gh release create v1.4.0`。libmpv 版本不變的話,在 notices 註明沿用同一個 build(同 v1.3.2)。CI 維持只能手動觸發。

## 待使用者確認的決定
1. 版本號用 **1.4.0**(新功能)還是 1.3.3?
2. 自動調整畫質**預設開啟**?(計畫:開啟)
5. 網速恢復時**播放中途**就升回(會重開 1–3 秒),還是等到下一部才升?(計畫:播放中途,依使用者要求)
3. 重連次數由 2 次改為 **3 次**並加退避?
4. 一般 HLS / 直播的 `hls-bitrate` 限制是否這次一起做?(計畫:列為後續)
