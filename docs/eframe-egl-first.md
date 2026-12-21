# eframe：讓應用程式選擇「優先使用 EGL」(上游化提案)

## 現況(2026-11-30 確認)

- 本專案用 `vendor/eframe`(eframe 0.37.0 加上小修改),因為 Windows 上要讓 OpenGL 走 ANGLE(EGL → Direct3D 11),
  AMD / Intel 顯示卡才能把硬體解碼直通給繪圖,效率最好。
- eframe 最新版仍是 **0.37.0**;`main` 分支的 `crates/eframe/src/native/glow_integration.rs` 一樣把 glutin 的偏好寫死成
  `ApiPreference::FallbackEgl`,`NativeOptions` 沒有相關選項。原始碼旁的註解寫著「之後可能用環境變數或 native_options 開放」。
- GitHub 上沒有進行中的相關 PR / issue(相關歷史:emilk/egui#2526 選了 FallbackEgl 的理由、#5408 修正誤改成 PreferEgl)。
- 結論:**上游還不支援,`vendor/eframe` 暫時保留**。下面是最小修改的 patch 與 PR 說明,要不要送出由你決定(送 PR 是對外發布的動作,請自己操作)。

## 目前 vendor 的修改

`vendor/eframe/src/native/glow_integration.rs`:

1. 設定環境變數 `EFRAME_GL_PREFER_EGL` 時改用 `ApiPreference::PreferEgl`(本專案在 `main()` 裡、建立任何執行緒前設定)。
2. 測試用:`EFRAME_GL_FORCE_GLES` 時先嘗試 OpenGL ES context(在沒有 ANGLE 的機器上模擬 ANGLE 的環境)。這一項只是除錯用,**不送上游**。
3. 原生 OpenGL(WGL)初始化失敗時,改用 EGL(ANGLE)重試一次(獨顯失聯時 WGL 只剩 Windows 內建的 OpenGL 1.1)。
   ANGLE 換顯示卡的部分在 `vendor/glutin`。**不送上游**。

## 給上游的 patch(建議做法:NativeOptions 的欄位)

用 `NativeOptions` 的欄位比環境變數好:型別安全、有文件、不會被其他程式的環境變數影響。
glutin 的型別沒有從 eframe 匯出,所以用一個 `bool`,預設 `false` 維持現有行為。

```diff
--- a/crates/eframe/src/epi.rs
+++ b/crates/eframe/src/epi.rs
@@ pub struct NativeOptions {
     #[cfg(feature = "glow")]
     pub glow_options: egui_glow::GlowConfiguration,
+
+    /// Try EGL before the platform's native GL API (WGL on Windows, GLX on X11) when creating
+    /// the OpenGL context for the `glow` renderer.
+    ///
+    /// Useful on Windows with ANGLE (`libEGL.dll` / `libGLESv2.dll` next to the executable),
+    /// which renders through Direct3D 11. If EGL isn't available, the native API is used as usual.
+    ///
+    /// Defaults to `false` (native API first, EGL as fallback).
+    #[cfg(feature = "glow")]
+    pub prefer_egl: bool,
@@ impl Default for NativeOptions {
             #[cfg(feature = "glow")]
             glow_options: Default::default(),
+            #[cfg(feature = "glow")]
+            prefer_egl: false,

--- a/crates/eframe/src/native/glow_integration.rs
+++ b/crates/eframe/src/native/glow_integration.rs
@@ impl GlutinWindowContext {
         let display_builder = glutin_winit::DisplayBuilder::new()
-            // we might want to expose this option to users in the future. maybe using an env var or using native_options.
-            //
             // The justification for FallbackEgl over PreferEgl is at https://github.com/emilk/egui/pull/2526#issuecomment-1400229576 .
-            .with_preference(glutin_winit::ApiPreference::FallbackEgl)
+            // Apps can opt into PreferEgl with `NativeOptions::prefer_egl`.
+            .with_preference(if native_options.prefer_egl {
+                glutin_winit::ApiPreference::PreferEgl
+            } else {
+                glutin_winit::ApiPreference::FallbackEgl
+            })
```

(`GlutinWindowContext::new` 已經拿得到 `native_options`;實際行號依上游最新的 `main` 調整。)

上游接受後,本專案要做的事:

- `Cargo.toml` 移除 `[patch.crates-io]` 與 `vendor/eframe`,升級到含這個欄位的 eframe 版本。
- `main.rs`:把 `std::env::set_var("EFRAME_GL_PREFER_EGL", "1")` 改成 `native_options.prefer_egl = true`。
- `EFRAME_GL_FORCE_GLES` 測試開關改成在 ANGLE 機器上直接測(或保留成本機的 patch,不進正式版)。

## PR 說明(英文,可直接貼上)

**Title:** eframe: add `NativeOptions::prefer_egl` for the glow backend

**Body:**

> The glow backend always builds the glutin display with `ApiPreference::FallbackEgl`, and the source comment notes that this might be exposed to users in the future. This PR exposes it as an opt-in `NativeOptions::prefer_egl` (glow only, default `false`), so existing behavior doesn't change.
>
> **Use case:** on Windows, shipping ANGLE (`libEGL.dll` / `libGLESv2.dll`) next to the executable and preferring EGL lets the app render through Direct3D 11. For a video player built on eframe + libmpv this matters: with ANGLE, libmpv can pass D3D11 hardware-decoded frames straight to the renderer on AMD / Intel GPUs instead of copying them back through system memory. With `FallbackEgl`, WGL always wins on Windows, so ANGLE is never used. Today the only way to do this is to vendor eframe.
>
> **Behavior:** with `prefer_egl: true`, glutin tries EGL first and falls back to the native API (WGL / GLX) if EGL can't be loaded, so it's safe to turn on even when ANGLE isn't present.
>
> Tested: (fill in after building the patched upstream branch, e.g. Windows 11 with ANGLE → D3D11, and without ANGLE → falls back to WGL)
