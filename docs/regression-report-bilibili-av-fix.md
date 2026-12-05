# Bilibili 只有影像 / 只有聲音 修正:迴歸報告

## 原因
- 網址串流走 mpv 的 curl 後端,預設送開放式 Range(`bytes=0-`)。Bilibili 的 `upos-hz-mirrorakam.akamaized.net` 對它回 HTTP 403(`bilivideo.com` 主機正常);yt-dlp 每次解析隨機挑主機,影像與聲音是兩條獨立串流,被拒絕的那一軌被 mpv 當成播完,另一軌照常播。
- 原有看門狗只檢查「聲音完全沒有」,看不到影像軌消失或聲音播到一半停掉;重連選項(`stream-lavf-o`)對 curl 後端無效。

## 修正
1. `curl-max-request-size=10MiB` 設為全域選項(`features.rs`),Range 有長度上限。
2. 新增 `track_watchdog`(`playback.rs`)與 `TrackStall`(`netstat.rs`):網址播放中,播放位置前進但影像解碼器不存在(`estimated-vf-fps` 無值,5 秒)或 `audio-pts` 不動(3 秒)→ 走原本的退避重連。

## 驗證(Windows,libmpv 20261111,Bilibili BV1ZVkezSErR)
| 項目 | 修正前 | 修正後 |
|---|---|---|
| mpv 打到 akamaized 主機 | 8/8 HTTP 403 | 10 次 0 次 403 |
| 播放器實機 12 次開啟 | 約 4 成需要重連 | 0 次重連,皆正常播放 |
| 看門狗(舊版加看門狗、未加 Range 修正) | — | 實機偵測到影像軌停擺並自動重連 |
| 其他 Bilibili 影片 2 部、YouTube 1 部 | — | 正常 |
| `cargo test --release` | — | 204 通過(新增 4 個 TrackStall 測試) |
