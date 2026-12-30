# 第三方元件聲明 / Third-party notices

SimplePlayer 本身以 [GPL-3.0-or-later](LICENSE) 授權。以下元件**不包含在原始碼倉庫中**(`vendor/eframe`、`vendor/glutin` 與 `src/shaders/fsr1.glsl` 除外),而是由 `build.bat` 或程式執行時從官方來源下載,並各自適用其原本的授權條款。

SimplePlayer itself is licensed under [GPL-3.0-or-later](LICENSE). The components below are **not stored in this repository** (except `vendor/eframe`, `vendor/glutin` and `src/shaders/fsr1.glsl`); they are downloaded from their official sources by `build.bat` or at run time, and each remains under its own license.

## 隨發行版一起提供 / Bundled with release builds

| 元件 Component | 用途 Purpose | 來源 Source | 授權 License |
|---|---|---|---|
| libmpv (`libmpv-2.dll`,內含 FFmpeg 等) | 播放核心 / playback engine | [shinchiro/mpv-winbuild-cmake](https://github.com/shinchiro/mpv-winbuild-cmake)(備援 [zhongfly/mpv-winbuild](https://github.com/zhongfly/mpv-winbuild)) | GPL-3.0(該組建啟用了 GPL 元件 / built with GPL components);[mpv](https://github.com/mpv-player/mpv)、[FFmpeg](https://ffmpeg.org/legal.html) |
| ANGLE (`libEGL.dll`, `libGLESv2.dll`) | OpenGL ES → Direct3D 11 | 取自 [Electron](https://github.com/electron/electron/releases) 發行檔 | [BSD-3-Clause](https://chromium.googlesource.com/angle/angle/+/main/LICENSE) |
| yt-dlp | 網站影片解析 / site extraction | [yt-dlp/yt-dlp](https://github.com/yt-dlp/yt-dlp) | [Unlicense](https://github.com/yt-dlp/yt-dlp/blob/master/LICENSE) |
| Deno (`deno.exe`) | yt-dlp 需要的 JavaScript 執行環境 | [denoland/deno](https://github.com/denoland/deno) | [MIT](https://github.com/denoland/deno/blob/main/LICENSE.md) |

### libmpv 的對應原始碼 / Corresponding source for libmpv

各發行版附帶的 `libmpv-2.dll` 是哪一份組建,記錄在發行檔內的 `libmpv-source.txt`(v1.3.3 起)與下表。依 GPL 第 6 條,對應原始碼由下列上游專案提供:mpv 與 FFmpeg 的原始碼位於表中的 commit,組建腳本與各相依函式庫的版本見 mpv-winbuild-cmake 該次發行。

The exact `libmpv-2.dll` build shipped in each release is recorded in `libmpv-source.txt` inside the release (from v1.3.3) and in the table below. Corresponding source (GPL section 6) is the upstream source at the listed commits; the build scripts and dependency versions are in the listed mpv-winbuild-cmake release.

| SimplePlayer 版本 | libmpv 組建 Build | mpv | FFmpeg | `libmpv-2.dll` SHA-256 |
|---|---|---|---|---|
| v1.0.0 – v1.6.0、v1.8.1 – v2.0.2 | [shinchiro/mpv-winbuild-cmake `20261111`](https://github.com/shinchiro/mpv-winbuild-cmake/releases/tag/20261111)(`mpv-dev-x86_64-20261111-git-bcde6b93cc.7z`) | [`bcde6b93cc`](https://github.com/mpv-player/mpv/commit/bcde6b93cc)(v0.42.0-38) | [`N-128766-gcd4e96eb3`](https://github.com/FFmpeg/FFmpeg/commit/cd4e96eb3) | `88504ee5560942a955405e99dfb5971368e4cf851321f36565bf2a667271db1b` |

若上游連結失效,可在本專案的 [Issues](https://github.com/iansu0826-collab/SimplePlayer/issues) 索取對應原始碼。
If an upstream link stops working, request the corresponding source through this project's Issues.

## 原始碼中包含 / Included in this repository

| 元件 Component | 說明 Notes | 授權 License |
|---|---|---|
| [eframe](https://github.com/emilk/egui/tree/main/crates/eframe) 0.37.0(`vendor/eframe`) | **修改版**:加入「EGL 優先」與測試用開關,見 [docs/eframe-egl-first.md](docs/eframe-egl-first.md)。Modified: adds a "prefer EGL" switch and a test-only GLES switch. | MIT OR Apache-2.0([LICENSE-MIT](vendor/eframe/LICENSE-MIT)、[LICENSE-APACHE](vendor/eframe/LICENSE-APACHE)) |
| [glutin](https://github.com/rust-windowing/glutin) 0.32.3(`vendor/glutin`) | **修改版**:ANGLE 在預設顯示卡初始化失敗時改試其他顯示卡。Modified: retries ANGLE on other adapters when the default one fails to initialize. | Apache-2.0([LICENSE](vendor/glutin/LICENSE)) |
| [AMD FidelityFX Super Resolution 1](https://github.com/GPUOpen-LibrariesAndSDKs/FidelityFX-SDK)(`src/shaders/fsr1.glsl`) | 放大銳化著色器,取自 agyild 的 [mpv 移植版](https://gist.github.com/agyild/82219c545228d70c5604f865ce0b0ce5)。**修改版**:只保留亮度平面的兩個步驟,參數改為固定值。Upscaling and sharpening shader from agyild's mpv port. Modified: only the two luma passes are kept and the parameters are fixed. | MIT(授權文字在檔案開頭 / license text at the top of the file) |

其他 Rust 相依套件列在 `Cargo.toml` / `Cargo.lock`,各自的授權可用 `cargo tree` 或 [cargo-about](https://github.com/EmbarkStudios/cargo-about) 等工具列出。
Other Rust dependencies are listed in `Cargo.toml` / `Cargo.lock` under their own licenses.

## 使用者選用時才下載 / Downloaded only when the user opts in

| 元件 Component | 用途 Purpose | 來源 Source | 授權 License |
|---|---|---|---|
| llama.cpp b12503(Vulkan 版) | 本機字幕翻譯 / local subtitle translation | [ggml-org/llama.cpp](https://github.com/ggml-org/llama.cpp) | MIT |
| Gemma 4 E4B(GGUF) | 本機翻譯模型 / local translation model | [Hugging Face: google](https://huggingface.co/google) | [Gemma Terms of Use](https://ai.google.dev/gemma/terms) |
| whisper.cpp v1.8.2(自行編譯的 Vulkan 版,GPU 加速,原始碼為官方 v1.8.2 未修改;[下載](https://github.com/iansu0826-collab/SimplePlayer/releases/tag/whisper-vulkan-v1.8.2)) | 即時語音字幕 / live speech subtitles | [ggml-org/whisper.cpp](https://github.com/ggml-org/whisper.cpp) | MIT |
| OpenAI Whisper 模型(ggml) | 即時語音字幕 / speech recognition models | [Hugging Face: ggerganov/whisper.cpp](https://huggingface.co/ggerganov/whisper.cpp) | MIT |
| Silero VAD(ggml) | 語音偵測 / voice activity detection | [Hugging Face: ggml-org/whisper-vad](https://huggingface.co/ggml-org/whisper-vad) | MIT |

## 線上服務 / Online services

SimplePlayer 可連線到下列第三方服務(多數預設關閉或只在使用者操作時連線)。本專案與這些服務**沒有任何關係**,也不代表其認可;取得的歌詞、字幕、彈幕等內容的著作權屬原權利人。部分介面為非官方介面,可能隨時失效。使用時請遵守各服務的使用條款與所在地法律。

SimplePlayer can contact the third-party services below (most are off by default or only used on demand). This project is **not affiliated with or endorsed by** any of them; lyrics, subtitles and comments retrieved remain the property of their rights holders. Some endpoints are unofficial and may stop working at any time. Please follow each service's terms and your local laws.

- 歌詞 / Lyrics:Better Lyrics、LRCLIB、網易雲音樂 NetEase Cloud Music、酷狗 Kugou(網易雲與酷狗為非官方介面 / NetEase and Kugou are unofficial)
- 字幕 / Subtitles:OpenSubtitles.com(需使用者自己的 API 金鑰 / user-supplied API key)
- 略過片段 / Segment skipping:SponsorBlock、BilibiliSponsorBlock
- 字幕翻譯 / Subtitle translation:Google Cloud Translation 等(需使用者自己的 API 金鑰 / user-supplied API key)
- 影片網站 / Video sites(透過 yt-dlp):YouTube、Bilibili、Twitch、Niconico 等
