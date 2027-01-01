fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=icon.ico");
    // 內嵌 exe 圖示(Windows)。失敗不影響編譯,只是 exe 沒有圖示。
    #[cfg(windows)]
    {
        if std::path::Path::new("icon.ico").exists() {
            let mut res = winres::WindowsResource::new();
            res.set_icon("icon.ico");
            res.set("FileDescription", "SimplePlayer");
            res.set("ProductName", "SimplePlayer");
            // 完整的版本資訊:資訊太少的未簽章 exe 容易被 Defender 的機器學習判斷誤報(1.3.3 曾被報為 Bearfoos.A!ml)
            res.set("CompanyName", "SimplePlayer project");
            res.set("LegalCopyright", "Copyright (C) 2026 SimplePlayer contributors. GPL-3.0-or-later");
            res.set("OriginalFilename", "SimplePlayer.exe");
            res.set("InternalName", "SimplePlayer");
            res.set("Comments", "Open-source media player based on libmpv: https://github.com/iansu0826-collab/SimplePlayer");
            res.set_language(0x0404);
            // per-monitor v2 DPI 感知(不依賴 winit 的預設行為);維持 Common Controls v6 / 長路徑 / UTF-8 不變動
            res.set_manifest(
                r#"<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <application xmlns="urn:schemas-microsoft-com:asm.v3">
    <windowsSettings>
      <dpiAware xmlns="http://schemas.microsoft.com/SMI/2005/WindowsSettings">true/pm</dpiAware>
      <dpiAwareness xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">permonitorv2,permonitor</dpiAwareness>
    </windowsSettings>
  </application>
  <compatibility xmlns="urn:schemas-microsoft-com:compatibility.v1">
    <application>
      <supportedOS Id="{8e0f7a12-bfb3-4fe8-b9a5-48fd50a15a9a}"/>
    </application>
  </compatibility>
</assembly>"#,
            );
            if let Err(e) = res.compile() {
                println!("cargo:warning=無法內嵌圖示: {e}");
            }
        }
    }
}
