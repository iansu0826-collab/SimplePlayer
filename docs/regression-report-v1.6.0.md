# SimplePlayer 1.6.0 實機測試報告

測試環境:Windows 11、AMD Ryzen 7 3700X、RX 6600、隔離的 `%APPDATA%`(不動到正式設定)。

| 功能 | 測試方式 | 結果 |
|---|---|---|
| 播放清單播放紀錄 | 開音樂資料夾、勾「保存」、播放第 2 首至 0:52、關閉視窗後重開 | 第 1 首顯示打勾、目前項目與位置(52 秒)還原 |
| 恢復原始排序 | 以反轉排序後,「排序 → 恢復原始排序」 | 順序回到 1、2、3… |
| YouTube / YouTube Music 同步 | 單元測試(合併、保存格式) | 通過;未做實機網路測試 |
| 音樂畫面邊距 | 自動邊距實機畫面;手動邊距單元測試 | 歌詞右邊距 = 封面左邊距,隨視窗縮放 |
| Whisper 本機影片 | 國語影片、small 模型 | 字幕產生,輸出繁體字 |
| Whisper 串流 + Gemma 翻譯 | YouTube 英文短片 | 雙語字幕(譯文在上)顯示於畫面 |

- `cargo test --release --locked`:215 項通過
- `cargo clippy --release --locked --all-targets -- -D warnings`:零警告
