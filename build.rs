fn main() {
    // 內嵌 exe 圖示(Windows)。失敗不影響編譯,只是 exe 沒有圖示。
    #[cfg(windows)]
    {
        if std::path::Path::new("icon.ico").exists() {
            let mut res = winres::WindowsResource::new();
            res.set_icon("icon.ico");
            res.set("FileDescription", "SimplePlayer");
            res.set("ProductName", "SimplePlayer");
            if let Err(e) = res.compile() {
                println!("cargo:warning=無法內嵌圖示: {e}");
            }
        }
    }
}
