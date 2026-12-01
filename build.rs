fn main() {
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
            if let Err(e) = res.compile() {
                println!("cargo:warning=無法內嵌圖示: {e}");
            }
        }
    }
}
