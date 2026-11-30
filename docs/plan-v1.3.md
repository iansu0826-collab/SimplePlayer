# SimplePlayer v1.3.0 — 2 bug fixes + 5 features, regression, release

> 在新的工作階段執行時:請讀這份文件,照「Bug fixes → Features → Verification → Release」的順序實作。
> 開始前先建立分支 `feature/v1.3`(目前 `main` 在 `e37dab5 SimplePlayer 1.2.2`,工作樹乾淨)。

## Context
The user reported two bugs (IME cannot type Chinese in the playlist rename box; after closing the first window, the second window can never save playlists) and asked for five features: more phone-remote controls, full-playlist sync in Watch Together, animated music-view backgrounds with tunable look, customizable lyrics (size/animation/font), and more free no-signup lyrics sources (NetEase, Kugou, QQ Music chosen) with auto-pick + manual picker. Afterwards: regression verification and a GitHub release from `main`, following the established process (see "Release" below).

User decisions (already confirmed):
- Lyrics sources = NetEase + Kugou + QQ Music, in addition to LRCLIB.
- Watch Together playlist is editable by everyone (host-authoritative).
- Guests resolve local files by file name.
- On primary takeover, merge the saved playlists in as tabs.

Work on branch `feature/v1.3`, fast-forward to `main` at the end. Version → 1.3.0.

## Bug fixes

### B1. IME in rename dialog — `src/playlist.rs:439-469`
Root cause: `r.request_focus()` (`playlist.rs:450`) runs every frame. In egui 0.37, `request_focus` calls `interrupt_ime()` (`egui-0.37.0/src/memory/mod.rs:923-926`), the frame output then sets `ime.should_interrupt_composition` (`context.rs:3173-3177`), and egui-winit toggles `set_ime_allowed(false/true)` (`egui-winit-0.37.0/src/lib.rs` ~1271), which discards the composition on every frame. Pasting works because it bypasses the IME. Nothing else in `src/` or `vendor/eframe` disables the IME.

Fix: change `tab_rename: Option<(usize, String)>` to carry a `focused: bool` (same pattern as `bookmarks.rs:247-249` / `yt.rs:427-429`) and call `request_focus()` only on the first frame. Grep all `request_focus` call sites to confirm there are no other per-frame callers (currently only bookmarks.rs, playlist.rs, yt.rs).

### B2. Primary takeover — `src/main.rs:123-162`, `tabs.rs`, `remote.rs`
Root cause: `INSTANCE_SLOT` is a `OnceLock<usize>` set once at startup (`main.rs:1419-1421`, from `acquire_slot`, a named mutex `Local\SimplePlayer-slot-{n}`). When window 0 exits, its mutex is freed, but window 1 never re-checks, so `is_primary()` stays false.

Code that depends on `is_primary()`: `tabs.rs:159` (`init_tabs` loads playlists.json), `tabs.rs:190` (`save_tabs`), `tabs.rs:329` (`set_tab_saved` OSD), `playlist.rs:543-545` (Save checkbox disabled), `remote.rs:287` (`remote_init` only on primary), `store.rs:538` (`Settings::save`: non-primary doesn't overwrite `win_*`). `ui.rs:765` passes `SP_SLOT` on restart.

Fix:
- Replace `INSTANCE_SLOT: OnceLock<usize>` with `AtomicUsize`; store the slot's mutex HANDLE so it can be closed.
- Add `try_promote()` (Windows): non-primary windows call `try_slot(0)` every ~1.5 s (from an existing per-frame tick, rate-limited). On success: close the old slot handle, set slot 0, then on the UI thread run `App::on_promoted()`:
  - load `playlists.json` via `tabs::load()` and append those tabs (marked `saved`) to the current tabs, so nothing saved is lost; then `save_tabs()`.
  - `remote_init()` if `remote_enabled`.
  - OSD note "此視窗已成為主視窗,可以保存播放清單" / "This window is now the main window and can save playlists".
- The playlist "Save" checkbox and `set_tab_saved` start working on their own because they read `is_primary()`.

## Features

### F1. Phone remote — more controls (`src/remote.rs`, `src/remote.html`)
Current state: hand-written HTTP server (port 8780, LAN only, token in path). Endpoints: `GET /r/{token}`, `GET /api/{token}/state`, `GET /api/{token}/list`, `POST /api/{token}/cmd`. `enum Cmd { Act(Act), Seek, Volume, Speed, Sleep, Play(usize) }` (`remote.rs:20-28`, `parse_cmd` at `:60`, `ALLOWED` at `:31-57`). Dispatched in `App::remote_tick` (`remote.rs:321`) → `run_action` (`keymap.rs:445`), `seek_abs`, `set_volume`, `set_speed`, `sleep_set/sleep_minutes`, `play_index` (`playback.rs:185`). State JSON built every 300 ms (`remote.rs:356-360`). The page polls `/state` every 1 s.

Plan:
- Buttons for actions already in `ALLOWED` but missing from the page: seek ±5/±30, seek start, prev/next chapter, speed reset, sub visible, screenshot, sponsor skip.
- Add to `ALLOWED`: `ab_loop`, `frame_back/fwd`, sub delay ±, bookmark_add/next/prev, zoom/rotate reset, danmaku toggle.
- New `Cmd` variants: `Track{kind, id}` (uses `tracks::select_track` `tracks.rs:76` / `tracks_of` `:72`), `EndAction(stop|next|loop)` (writes `settings.end_action`, `store.rs:450`), `Chapter(i)`, `Tab(i)` (switch playing tab), `Remove(i)`, `Move(from,to)`.
- State JSON adds: audio/sub track lists + selected ids, chapters (title, time), current chapter, `end_action`, A-B loop state, tab names + play_tab, sub delay.
- Page: reorganize into collapsible sections (Playback / Audio & subtitles / Video / Playlist), mobile-friendly; track & chapter pickers as `<select>`; playlist items get remove / up / down.
- Fix list-change detection: the current `ListSig` (`remote.rs:263`, `:345`) misses reorders and mid-list edits. Replace it with a playlist revision computed from a cheap hash of `(play_tab, playlist, yt_titles.len())` every ~500 ms (shared helper `App::pl_rev()`, also used by F2).
- Keep `OpenUrl`/`OpenFile` rejected (existing test `remote.rs:441`). Extend the `parse_cmd` unit tests for the new commands.

### F2. Watch Together — whole-playlist sync (`src/together.rs`)
Current state: TCP newline-delimited JSON, port 8781, `PROTO = 1` (`together.rs:17`), `MAX_LINE = 64 KiB` (`:19`). `enum Msg { Hello, Welcome, Reject, State{pos,paused,speed,media,title,dur}, Req{op,pos}, Peers, Ping, Pong }` (`:21-33`). Host: `Host::start` (`:142`), `wt_host_tick` (`:549`), `wt_detect_local` (`:512`). Guest: `Guest::connect` (`:283`), `wt_guest_tick` (`:612`), `wt_apply_host` (`:673`), auto-open of URLs via `settings.wt_auto_open`. `wt_media()` (`:428`) = full URL or file name only. Playlist model: `App.playlist: Vec<PathBuf>`, `idx`, `yt_titles`, `play_tab`; `tabs::Tab` (`tabs.rs:30-39`); URL vs local by `features::is_url_path` (`features.rs:25`).

Plan:
- `PROTO = 2` (old clients get the existing clean "version" reject). Raise `MAX_LINE` to 2 MiB; cap the list at 3000 items.
- New messages: `List { rev, idx, items: Vec<Item{media, title, url: bool}> }`; `Edit { op: EditOp }` with typed `EditOp { Play(i), Add(Vec<String> /*URLs or file names*/), Remove(i), Move(from,to) }`.
- Host: broadcasts `List` on join and whenever `pl_rev()` changes; applies guests' `Edit`s to its playing list (host-authoritative), which bumps rev and rebroadcasts. Guest local-file adds are by file name and resolved on the host the same way guests resolve them.
- Guest: mirrors the list into a dedicated "一起看" tab (`new_tab` `tabs.rs:278` / `prepare_target_tab` `:228`, never overwriting a saved tab); follows `idx` by playing the resolved entry, replacing the one-URL-at-a-time auto-open path; local edits (play item, add, remove, reorder in the playlist window) are sent as `Edit` instead of being applied locally.
- Local-file resolution by file name: search the guest's other tabs, history, plus folders in a new setting `wt_media_dirs` (picked in the Watch Together window, scanned in a background thread, recursive with a depth/file-count cap). Unresolved items are shown greyed with a "missing" tooltip; playing one shows an OSD and falls back to the mismatch state.
- Unit tests: Msg serde round-trip, EditOp apply on a Vec, file-name resolution.

### F3. Music view animated background (new `src/musicbg.rs`, hooked from `audioview.rs`)
Current state: the mpv frame is drawn as an egui image (`ui.rs:420-425`), then `audio_view_ui` (`ui.rs:427`) paints on top. With a cover, the black is mpv's margins around the cover (`set_margins`, `audioview.rs:364-373`); without one, egui fills `rgb(14,15,19)` (`audioview.rs:407-411`). Layout in `audio_layout()` (`audioview.rs:519-536`). Repaint every 100 ms while playing (`audioview.rs:505-507`). No audio analysis exists; the precedent for reading audio metadata is ebur128 via `af-metadata/spmeter` (`features.rs:229`, `quality.rs:103-116`). The af chain is built in `af_chain` (`features.rs:238`).

Plan:
- Settings (`store.rs` ~214-222 and defaults ~324, `#[serde(default)]`): `mbg_effect` (Off=black / Aurora / Pulse / Particles / Bars / Cover blur), `mbg_brightness`, `mbg_saturation`, `mbg_blur`, `mbg_speed`, `mbg_reactive` (react to audio), `mbg_color` (from cover / accent / custom color). UI in the settingswin "Music" section (`settingswin.rs:211-230`), sliders apply immediately.
- Colors: when a cover exists, grab it once per track with mpv `screenshot-raw video` → downsample to 32×32 → extract a 3-5 colour palette; also upload it as a tiny egui texture for "Cover blur" (linear upscaling of a tiny texture = blur; `mbg_blur` chooses the downsample size and layered offset draws). Streams/no cover: accent-derived palette.
- Audio reactivity: when the effect is active and reactive, append `@viz:lavfi=[astats=metadata=1:reset=1:measure_overall=RMS_level+Peak_level:measure_perchannel=none]` to `af_chain` and read `af-metadata/viz` like the ebur128 reader; smooth into level/beat values. Removed from the chain when off.
- Drawing: egui meshes (radial gradient blobs, rings, particles, pseudo-bars driven by level + noise), brightness/saturation applied in HSV before painting. Painted before the lyrics text; when a cover is shown, the mpv cover sub-rect is re-drawn on top of the background (same texture, UV-cropped to the cover box from `audio_layout()`).
- Repaint ~30 fps only while visible, playing, and effect ≠ Off (keep the current 100 ms when Off).

### F4. Lyrics customization (`audioview.rs:468-507`, `main.rs:297 setup_fonts`)
Current state: current line 19 px in `ACCENT` (`main.rs:224`), others 16 px fading by distance, fixed `line_h = 30.0`, smooth scroll via `animate_value_with_time(.., 0.25)`, no wrap. Fonts: `setup_fonts` mmaps the first found CJK font (msjh/msyh/mingliu/simsun/YuGothM/malgun) as `"cjk"` fallback. `substyle::font_families()` (`substyle.rs:188-231`) lists installed families from the registry but drops the file names.

Plan:
- Settings: `lyr_size` (base px, current-line scale), `lyr_font` (family name; default = existing CJK font), `lyr_anim` (None / Smooth scroll / Fade / Zoom / Glow-karaoke), `lyr_align` (center/left), `lyr_color` (highlight colour, default ACCENT), `lyr_translation` (show the NetEase translation line when available), `lyr_wrap` (wrap long lines).
- Font: extend `substyle::font_families()` to also return the registry value data (font file), resolve under `%WINDIR%\Fonts` / `%LOCALAPPDATA%\Microsoft\Windows\Fonts`, mmap via `fontmap::MappedFile`, register as `FontFamily::Name("lyrics")` with `cjk` fallback, and re-`set_fonts` when the choice changes.
- Rendering: animations driven by `animate_value_with_time`; line height derived from size; wrap via `layout` with width; per-line alpha/scale per mode.
- Settings UI with a small preview line.

### F5. Multiple lyrics sources + picker (refactor `src/lrclib.rs` → `src/lyrics/` with `mod.rs`, `lrclib.rs`, `netease.rs`, `kugou.rs`, `qq.rs`)
Current state: `lrclib.rs` uses ureq 3 (10 s timeout, 1 MB cap, UA `SimplePlayer vX`); `fetch()` (`:265-284`) tries `/api/get` then `/api/search` + `pick_best` (`:224-244`, synced only, ≤5 s duration diff, returns one result). `Query::build` (`:173-201`), `clean_title` (`:108-149`, tests `:295-320`). Flow in `audioview.rs`: `audio_online_lyrics` (`:276-319`, thread "lrclib" + mpsc), `poll_online` (`:321-352`), auto trigger (`:384-392`) gated by `lrclib_auto`; local .lrc takes priority (`:334`); `parse_lrc` (`:45-92`). Manual button in `controls.rs:286`. No picker exists.

Plan:
- Common types: `Candidate { source, id, title, artist, album, dur, synced }`, `fn search(q:&Query) -> Vec<Candidate>`, `fn fetch(c) -> Found (Synced(lrc, Option<translation>) | Plain | Instrumental | Nothing)`. Reuse `Query::build`, `clean_title`, `parse_lrc`, and the existing ureq agent settings.
- Endpoints (verify live during implementation; drop any that fail, with a note):
  - NetEase: `music.163.com/api/search/get/web?type=1&s=…` → `api/song/lyric?id=…&lv=1&tv=-1` (lrc + tlyric).
  - Kugou: `lyrics.kugou.com/search?ver=1&man=yes&client=pc&keyword=…&duration=ms` → `download?…&fmt=lrc&charset=utf8` (base64 content).
  - QQ: `c.y.qq.com/soso/fcgi-bin/client_search_cp?w=…&format=json` → `c.y.qq.com/lyric/fcgi-bin/fcg_query_lyric_new.fcg?songmid=…&format=json&nobase64=1` with `Referer: https://y.qq.com/`.
- Auto flow: search all enabled sources in parallel threads; score each candidate (duration diff ≤5 s, normalized title/artist similarity, synced bonus, the user's primary-source priority); fetch and show the best; keep the full candidate list.
- Settings: `lyr_sources` enabled list + order (primary first); keep `lrclib_auto` as "auto search online" (rename the label to a generic one).
- Picker: a "歌詞來源: NetEase ▾ / 換一個…" button in the music view plus the existing "Find lyrics" button → a window listing all candidates grouped by source (title, artist, duration diff, synced badge) with a preview of the first lines. Choosing one loads it and remembers the choice (source+id) per song key in `lyrics_choice.json` (capped LRU, 2000 entries). Also a lyrics offset ± nudge in the picker.
- Unit tests: each source's response parsing from captured sample JSON, scoring/ranking, Kugou base64 decode.

## Verification (regression)
1. `cargo clippy --all-targets -- -D warnings` and `cargo test` (existing + new unit tests).
2. E2E (same approach as earlier releases): build release, temp **absolute** `APPDATA`, `SP_INDEPENDENT=1`, `SP_DEBUG_LOG`, `SP_DEBUG_NAV` scripted actions; generate test media by driving libmpv's encoder from Python ctypes (no ffmpeg on this machine); window screenshots via PowerShell CopyFromScreen; kill leftover test instances before rebuilding; YouTube tests need the packaged `dist\SimplePlayer` layout.
   - B1: open the rename window, confirm focus is requested once (debug log), plus a manual-style check by posting WM_IME/char input; screenshot.
   - B2: start two instances, kill the first, confirm the second logs promotion, the Save checkbox is enabled, and playlists.json contains the merged tabs.
   - F1: run the remote, curl `/state`, POST each new command, assert effects in the debug log; screenshot the page in Playwright/Chromium at phone size.
   - F2: two local instances (host + guest) on 127.0.0.1, sync the list, guest edit → host applies, local-file resolution with a temp folder.
   - F3/F4: music view screenshots for each effect type and the lyric animation/font settings.
   - F5: live lookups for a few known songs (Chinese + English) from each source; picker screenshot.
3. Re-run the v1.2.x regression checklist (`docs/regression-report-v1.2.2.md`) for unaffected areas.
4. Write `docs/regression-report-v1.3.0.md`.

## Release
Bump Cargo.toml to 1.3.0 → `cargo build --release` → rebuild `dist\SimplePlayer` like build.bat (exe renamed SimplePlayer.exe + libmpv/ANGLE/deno/yt-dlp from `libs\`, README, browser-extension) → `Compress-Archive` to `dist\SimplePlayer-v1.3.0-win64.zip` → `dist\release-notes-v1.3.0.md` (zh + en; note that the NetEase/Kugou/QQ sources are unofficial APIs) → commit, ff-merge to `main`, tag `v1.3.0`, push, `gh release create v1.3.0`. CI stays `workflow_dispatch` only (GitHub Actions minutes ran out). Update the memory file afterwards.
