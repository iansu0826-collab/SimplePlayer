# SimplePlayer 迴歸驗證報告(1.2.1 → 1.2.2)

- 日期:2026-11-30
- 基準版本:`main` @ `3e90997`(SimplePlayer 1.2.1)
- 測試環境:Windows 11 Pro 26300、rustc / cargo 1.100.0(stable-x86_64-pc-windows-msvc)、libmpv v0.42.0-38、yt-dlp(`libs\yt-dlp`)、Python 3.12(端對端測試腳本)
- 結論:**通過**。驗證過程發現 1 個這次改動造成的問題,已修正後重新驗證。

## 1. 新功能:YouTube Music

| 項目 | 說明 | 主要檔案 |
|------|------|----------|
| 音樂畫面 | `music.youtube.com` 的網址使用音樂畫面(預設開啟,可在「偏好設定 → 音樂」關閉)。歌曲的影像(靜止的專輯封面)縮在封面方框;MV 的影片也縮在同一個位置 | `src/audioview.rs`、`src/store.rs`、`src/settingswin.rs` |
| 歌曲資訊 | mpv 的 ytdl hook 已把 YouTube Music 歌曲的演出者 / 專輯放進 metadata;預先解析(直接開啟 `edl://`)的路徑改用 `!global_tags` 帶入歌名 / 演出者 / 專輯 / 上傳者 | `src/ytdirect.rs` |
| 標題整理 | 只有影片標題時:拿掉「(Official Video)」「[MV]」「【歌詞】」「\| Official Audio」等段落與結尾字、拿掉開頭的「演出者 - 」、「演出者【歌名】Official MV」取括號內的歌名;沒有演出者時用頻道名稱(去掉「 - Topic」「VEVO」「 官方頻道」)。畫面顯示與 LRCLIB 查詢都用整理後的結果 | `src/lrclib.rs` |
| 播放清單 | 從 `music.youtube.com` 匯入的合輯 / 清單,每一首也用 YouTube Music 的網址(保留音樂畫面);預先解析與分頁存檔都接受這種網址 | `src/ytlist.rs`、`src/yt.rs`、`src/tabs.rs` |

沒有新增相依套件。

## 2. 測試範圍與結果

| # | 項目 | 方法 | 結果 |
|---|------|------|------|
| 1 | 靜態檢查 | `cargo clippy --all-targets -- -D warnings` | 0 warning |
| 2 | 單元測試 | `cargo test` | 157 / 157 通過(1.2.1 原有的 155 項全部通過;新增 2 項:YouTube 標題整理、YouTube Music 網址判斷;ytdirect、ytlist、tabs 的既有測試加上 YouTube Music 的案例) |
| 3 | 1.2.1 端對端測試 | 重跑全部 45 項(快捷鍵含實際按鍵、手機遙控、睡眠定時、純音訊、一起看、LRCLIB) | 全部通過 |
| 4 | YouTube Music 歌曲 | 實際開啟 `music.youtube.com/watch?v=lYBUbBu4W08` | 音樂畫面、專輯封面縮到方框、讀到演出者與專輯、LRCLIB 歌詞載入 |
| 5 | YouTube Music 上的 MV | `music.youtube.com/watch?v=dQw4w9WgXcQ` | 影片縮在封面位置;以「Never Gonna Give You Up / Rick Astley」查詢並載入歌詞;畫面顯示整理過的歌名與演出者 |
| 6 | 一般 YouTube | `www.youtube.com/watch?v=dQw4w9WgXcQ`(開啟自動歌詞) | 維持影片畫面,沒有查詢歌詞 |
| 7 | 關閉設定 | YouTube Music 歌曲、關閉「YouTube Music 的網址也使用音樂畫面」 | 以影片方式播放 |
| 8 | YouTube Music 合輯 | `…&list=RDAMVMlYBUbBu4W08`,跳到下一首 | 清單匯入(395~500 首);下一首預先解析後直接開啟(`prefetched, direct`),網址仍是 `music.youtube.com`、metadata 有上傳者(`!global_tags`)、音樂畫面與歌詞正常 |

全部端對端測試共 59 項,另以直接送按鍵訊息的方式再驗證 5 項快捷鍵,全部通過。測試都以暫存資料夾作為 `APPDATA`、加上 `SP_INDEPENDENT=1` 執行,不影響使用者的設定與已開著的播放器。YouTube 相關項目需要網路,以打包後的資料夾(含 yt-dlp)執行。

## 3. 發現並修正的問題

### 問題 1:YouTube Music 合輯的下一首不會預先解析(這次改動造成)
- 現象:清單項目改成 `music.youtube.com` 網址後,預先解析只接受 `www.youtube.com/watch?v=`,下一首改回由 ytdl hook 開啟(切歌較慢);分頁存檔也會丟掉這些項目的標題。
- 修正:預先解析與分頁存檔都接受兩種網址;新增對應的單元測試與端對端測試(確認下一首以 `prefetched, direct` 開啟)。

## 4. 注意事項

- 標題整理是依常見寫法的推測,少數標題寫法特殊的 MV 可能整理不正確,LRCLIB 也就查不到。
- MV 在音樂畫面裡仍會下載並播放影像;只想聽聲音可以用「只播放聲音」。
