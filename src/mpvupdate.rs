//! 檢查與更新 libmpv(播放核心,含 FFmpeg 解碼器;解碼器是最大的攻擊面,應該定期更新)。
//! - 查 GitHub 上 shinchiro/mpv-winbuild-cmake 的最新發行版,用檔名裡的 git 短雜湊和
//!   目前 libmpv 的 mpv-version 比較
//! - 下載 mpv-dev-x86_64-*.7z,比對 GitHub 公布的 SHA-256(和 build.bat 的 get-libmpv.ps1 一樣),
//!   解出 libmpv-2.dll 存成執行檔旁的 libmpv-2.dll.new;載入中的 DLL 不能覆蓋,所以下次啟動、
//!   載入 libmpv 之前才換上(先確認新的 DLL 能載入,舊的留一份 .old)
//! - 只在使用者按下「檢查」或開了「每週自動檢查」時連線

use super::*;
use crate::util::{hex, now_secs as now};
use sha2::{Digest, Sha256};
use std::io::Read;
use std::sync::mpsc;

const REPO: &str = "shinchiro/mpv-winbuild-cmake";
const MAX_ARCHIVE: u64 = 300 * 1024 * 1024;
const MAX_DLL: u64 = 500 * 1024 * 1024;
const MAX_TOTAL_EXTRACT: u64 = 1024 * 1024 * 1024;
const WEEK: u64 = 7 * 86_400;

#[derive(Debug, Clone, PartialEq)]
pub struct Release {
    pub tag: String,
    pub asset_name: String,
    pub url: String,
    pub sha256: Option<String>,
    pub size: u64,
    /// 檔名裡的 git 短雜湊
    pub git: String,
    pub page: String,
}

/// 「mpv v0.42.0-38-gbcde6b93c」→ "bcde6b93c"
pub fn local_git_hash(mpv_version: &str) -> Option<String> {
    let g = mpv_version.rsplit("-g").next().filter(|_| mpv_version.contains("-g"))?;
    let g: String = g.chars().take_while(|c| c.is_ascii_hexdigit()).collect();
    (g.len() >= 7).then_some(g.to_lowercase())
}

/// 「mpv-dev-x86_64-20251130-git-bcde6b9.7z」→ ("20251130", "bcde6b9")
pub fn parse_asset_name(name: &str) -> Option<(String, String)> {
    let rest = name.strip_prefix("mpv-dev-x86_64-")?.strip_suffix(".7z")?;
    let (date, git) = rest.split_once("-git-")?;
    (date.len() == 8 && date.bytes().all(|b| b.is_ascii_digit()) && git.len() >= 7 && git.bytes().all(|b| b.is_ascii_hexdigit()))
        .then(|| (date.to_string(), git.to_lowercase()))
}

/// 目前的 libmpv 和發行版是同一個 git 版本嗎(短雜湊比對前綴)
pub fn same_build(local: &str, remote: &str) -> bool {
    let n = local.len().min(remote.len()).min(9);
    n >= 7 && local[..n] == remote[..n]
}

pub fn parse_release(json: &str) -> Result<Release, String> {
    let v: serde_json::Value = serde_json::from_str(json).map_err(|_| t!("GitHub 回應格式錯誤", "Invalid response from GitHub").to_string())?;
    let assets = v["assets"].as_array().ok_or(t!("發行版沒有檔案", "The release has no files"))?;
    let a = assets
        .iter()
        .find(|a| a["name"].as_str().map(|n| parse_asset_name(n).is_some()).unwrap_or(false))
        .ok_or(t!("找不到 mpv-dev-x86_64 檔案", "mpv-dev-x86_64 file not found"))?;
    let name = a["name"].as_str().unwrap_or_default().to_string();
    let (_, git) = parse_asset_name(&name).ok_or(t!("檔名格式不符", "Unexpected file name format"))?;
    let prefix = format!("https://github.com/{REPO}/releases/download/");
    let suffix = format!("/{name}");
    let url = a["browser_download_url"]
        .as_str()
        .filter(|u| u.strip_prefix(&prefix).and_then(|r| r.strip_suffix(&suffix)).is_some_and(|tag| !tag.is_empty() && tag != "." && tag != ".." && !tag.contains(['/', '?', '#', '\\'])))
        .ok_or(t!("下載網址不正確", "Invalid download URL"))?
        .to_string();
    let sha256 = a["digest"]
        .as_str()
        .and_then(|d| d.strip_prefix("sha256:"))
        .filter(|h| h.len() == 64 && h.bytes().all(|b| b.is_ascii_hexdigit()))
        .map(|h| h.to_lowercase());
    Ok(Release {
        tag: features::clip_text(v["tag_name"].as_str().unwrap_or(""), 60),
        asset_name: name,
        url,
        sha256,
        size: a["size"].as_u64().unwrap_or(0),
        git,
        page: format!("https://github.com/{REPO}/releases/latest"),
    })
}

fn agent() -> ureq::Agent {
    crate::util::http()
        .timeout_global(Some(Duration::from_secs(600)))
        .timeout_recv_body(Some(Duration::from_secs(30)))
        .build()
        .into()
}

fn user_agent() -> String {
    format!("SimplePlayer/{}", env!("CARGO_PKG_VERSION"))
}

pub fn fetch_latest() -> Result<Release, String> {
    let mut r = agent()
        .get(&format!("https://api.github.com/repos/{REPO}/releases/latest"))
        .header("User-Agent", &user_agent())
        .header("Accept", "application/vnd.github+json")
        .call()
        .map_err(|e| tf!("無法連線到 GitHub:{e}", "Can't connect to GitHub: {e}"))?;
    let status = r.status().as_u16();
    let body = r.body_mut().with_config().limit(4 * 1024 * 1024).read_to_string().map_err(|e| e.to_string())?;
    if status != 200 {
        return Err(tf!("GitHub 回應 HTTP {status}{}", "GitHub returned HTTP {status}{}", if status == 403 { t!("(查詢太頻繁,請稍後再試)", " (too many requests, try again later)") } else { "" }));
    }
    parse_release(&body)
}

fn exe_dir() -> Option<PathBuf> {
    std::env::current_exe().ok().and_then(|e| e.parent().map(Path::to_path_buf))
}

fn valid_download_host(host: &str) -> bool {
    let h = host.to_ascii_lowercase();
    h == "github.com" || (h.ends_with(".githubusercontent.com") && h.len() > ".githubusercontent.com".len())
}

/// 下載、驗證、解出 DLL,存成 libmpv-2.dll.new
pub fn download(rel: &Release, progress: &dyn Fn(u64, u64)) -> Result<PathBuf, String> {
    use ureq::ResponseExt;
    let dir = exe_dir().ok_or(t!("找不到播放器資料夾", "Player folder not found"))?;
    let Some(want) = rel.sha256.clone() else {
        return Err(t!("GitHub 沒有公布這個檔案的 SHA-256,為了安全不自動更新;請重新執行 build.bat", "GitHub didn't publish a SHA-256 for this file, so it won't be updated automatically for safety; run build.bat again").into());
    };
    let mut r = agent().get(&rel.url).header("User-Agent", &user_agent()).call().map_err(|e| tf!("下載失敗:{e}", "Download failed: {e}"))?;
    if r.status().as_u16() != 200 {
        return Err(tf!("下載失敗 HTTP {}", "Download failed HTTP {}", r.status().as_u16()));
    }
    let host = r.get_uri().host().unwrap_or("");
    if !valid_download_host(host) {
        return Err(tf!("下載網址不正確:{host}", "Invalid download URL: {host}"));
    }
    let total = rel.size;
    let mut body = r.body_mut().with_config().limit(MAX_ARCHIVE).reader();
    let mut data = Vec::with_capacity(total.min(MAX_ARCHIVE) as usize);
    let mut buf = vec![0u8; 1 << 16];
    loop {
        let n = body.read(&mut buf).map_err(|e| tf!("下載失敗:{e}", "Download failed: {e}"))?;
        if n == 0 {
            break;
        }
        data.extend_from_slice(&buf[..n]);
        progress(data.len() as u64, total);
    }
    let got = hex(&Sha256::digest(&data));
    if got != want {
        return Err(tf!("SHA-256 不符,已放棄(預期 {want},實際 {got})", "SHA-256 mismatch, abandoned (expected {want}, got {got})"));
    }
    let mut dll: Option<Vec<u8>> = None;
    let mut skipped: u64 = 0;
    let mut reader = sevenz_rust2::ArchiveReader::new(std::io::Cursor::new(data), sevenz_rust2::Password::empty()).map_err(|e| tf!("無法解開壓縮檔:{e}", "Can't extract the archive: {e}"))?;
    reader
        .for_each_entries(|entry, rd| {
            let name = entry.name().rsplit(['/', '\\']).next().unwrap_or("").to_ascii_lowercase();
            if dll.is_none() && (name == "libmpv-2.dll" || name == "mpv-2.dll") {
                let mut v = Vec::new();
                rd.take(MAX_DLL).read_to_end(&mut v)?;
                dll = Some(v);
                return Ok(false); // 找到了,停止
            }
            // 其他檔案略過(仍要讀完才能往下);限制總解壓量避免 7z 炸彈
            let rem = MAX_TOTAL_EXTRACT.saturating_sub(skipped);
            let n = std::io::copy(&mut rd.take(rem + 1), &mut std::io::sink())?;
            skipped = skipped.saturating_add(n);
            if skipped > MAX_TOTAL_EXTRACT {
                return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "archive exceeds extraction limit").into());
            }
            Ok(true)
        })
        .map_err(|e| tf!("無法解開壓縮檔:{e}", "Can't extract the archive: {e}"))?;
    let dll = dll.ok_or(t!("壓縮檔裡沒有 libmpv-2.dll", "The archive has no libmpv-2.dll"))?;
    if dll.len() < 1024 * 1024 || &dll[..2] != b"MZ" {
        return Err(t!("解出的 libmpv-2.dll 不正確", "The extracted libmpv-2.dll is invalid").into());
    }
    let out = dir.join("libmpv-2.dll.new");
    let tmp = dir.join("libmpv-2.dll.tmp");
    let staged = (|| -> std::io::Result<()> {
        let mut f = std::fs::File::create(&tmp)?;
        std::io::Write::write_all(&mut f, &dll)?;
        f.sync_data()?;
        drop(f);
        std::fs::rename(&tmp, &out)
    })();
    if let Err(e) = staged {
        let _ = std::fs::remove_file(&tmp);
        return Err(tf!("無法寫入 {}:{e}(播放器資料夾可能沒有寫入權限)", "Can't write {}: {e} (the player folder may not be writable)", out.display()));
    }
    Ok(out)
}

/// 程式啟動、載入 libmpv 之前呼叫:有下載好的新版就換上
pub fn apply_pending() {
    let Some(dir) = exe_dir() else { return };
    crate::store::with_file_lock("mpv-update", || {
        let (cur, new, old) = (dir.join("libmpv-2.dll"), dir.join("libmpv-2.dll.new"), dir.join("libmpv-2.dll.old"));
        if !new.exists() {
            let _ = std::fs::remove_file(&old); // 上次換版留下的舊檔
            return;
        }
        // 先確認新的 DLL 能載入、而且是 libmpv
        let ok = unsafe { libloading::Library::new(&new) }
            .ok()
            .map(|lib| unsafe { lib.get::<unsafe extern "C" fn() -> u64>(b"mpv_client_api_version\0").is_ok() })
            .unwrap_or(false);
        if !ok {
            crate::dbg_t("mpvupdate: pending libmpv-2.dll.new does not load, discarded");
            let _ = std::fs::remove_file(&new);
            return;
        }
        let _ = std::fs::remove_file(&old);
        // 另一個播放器正在用目前的 DLL 時改名會失敗:下次再試
        if cur.exists() && std::fs::rename(&cur, &old).is_err() {
            crate::dbg_t("mpvupdate: libmpv-2.dll in use, update postponed");
            return;
        }
        if std::fs::rename(&new, &cur).is_err() {
            let _ = std::fs::rename(&old, &cur);
            return;
        }
        crate::dbg_t("mpvupdate: installed new libmpv-2.dll");
    });
}

pub enum Msg {
    Checked(Result<Release, String>),
    Progress(u64, u64),
    Downloaded(Result<PathBuf, String>),
}

pub struct UpdState {
    pub busy: bool,
    pub release: Option<Release>,
    pub status: String,
    pub progress: Option<(u64, u64)>,
    pub ready: bool,
    pub auto_checked: bool,
    tx: mpsc::Sender<Msg>,
    rx: mpsc::Receiver<Msg>,
}

impl Default for UpdState {
    fn default() -> Self {
        let (tx, rx) = mpsc::channel();
        Self { busy: false, release: None, status: String::new(), progress: None, ready: false, auto_checked: false, tx, rx }
    }
}

impl App {
    fn mpv_git(&self) -> Option<String> {
        self.mpv.get_string("mpv-version").and_then(|v| local_git_hash(&v))
    }

    pub(crate) fn mpv_check_update(&mut self) {
        if self.upd.busy {
            return;
        }
        self.upd.busy = true;
        self.upd.status = t!("檢查中…", "Checking…").into();
        let tx = self.upd.tx.clone();
        let wake = self.wake.clone();
        let _ = std::thread::Builder::new().name("mpv-update".into()).spawn(move || {
            let _ = tx.send(Msg::Checked(fetch_latest()));
            wake();
        });
    }

    pub(crate) fn mpv_download_update(&mut self) {
        let Some(rel) = self.upd.release.clone() else { return };
        self.upd.busy = true;
        self.upd.status = t!("下載中…", "Downloading…").into();
        let tx = self.upd.tx.clone();
        let wake = self.wake.clone();
        let _ = std::thread::Builder::new().name("mpv-update-dl".into()).spawn(move || {
            let last = std::cell::Cell::new(Instant::now());
            let p = |done: u64, total: u64| {
                if last.get().elapsed() > Duration::from_millis(200) {
                    last.set(Instant::now());
                    let _ = tx.send(Msg::Progress(done, total));
                    wake();
                }
            };
            let r = download(&rel, &p);
            let _ = tx.send(Msg::Downloaded(r));
            wake();
        });
    }

    /// 每幀:取回背景結果;開了「每週自動檢查」時,啟動後檢查一次
    pub(crate) fn poll_mpv_update(&mut self) {
        if !self.upd.auto_checked && self.settings.mpv_update_weekly && self.st.loaded {
            self.upd.auto_checked = true;
            if now().saturating_sub(self.settings.mpv_update_last) >= WEEK {
                self.settings.mpv_update_last = now();
                self.settings_dirty = Some(Instant::now());
                self.upd.status = "auto".into();
                self.mpv_check_update();
            }
        }
        while let Ok(m) = self.upd.rx.try_recv() {
            match m {
                Msg::Checked(r) => {
                    let auto = self.upd.status == "auto";
                    self.upd.busy = false;
                    match r {
                        Ok(rel) => {
                            let local = self.mpv_git().unwrap_or_default();
                            let newer = !same_build(&local, &rel.git);
                            self.upd.status = if newer { tf!("有新版:{}", "New version available: {}", rel.asset_name) } else { t!("已經是最新版", "Already up to date").into() };
                            if newer && auto {
                                self.osd(t!("libmpv 有新版,可在「設定 → 進階」更新", "A new libmpv is available; update it in Settings → Advanced"));
                            }
                            self.upd.release = newer.then_some(rel);
                        }
                        Err(e) => {
                            self.upd.status = if auto { String::new() } else { e };
                        }
                    }
                }
                Msg::Progress(d, t) => self.upd.progress = Some((d, t)),
                Msg::Downloaded(r) => {
                    self.upd.busy = false;
                    self.upd.progress = None;
                    match r {
                        Ok(_) => {
                            self.upd.ready = true;
                            self.upd.status = t!("已下載並驗證,下次啟動播放器時換上新版。", "Downloaded and verified; the new version is used the next time the player starts.").into();
                        }
                        Err(e) => self.upd.status = e,
                    }
                }
            }
        }
    }

    /// 設定視窗「進階」分頁
    pub(crate) fn mpv_update_ui(&mut self, ui: &mut egui::Ui) {
        crate::settingswin::section(ui, t!("播放核心(libmpv)", "Playback core (libmpv)"));
        let ver = self.mpv.get_string("mpv-version").unwrap_or_default();
        let ff = self.mpv.get_string("ffmpeg-version").unwrap_or_default();
        crate::settingswin::note(ui, tf!("目前:{ver}\nFFmpeg:{ff}", "Current: {ver}\nFFmpeg: {ff}"));
        ui.horizontal(|ui| {
            if ui.add_enabled(!self.upd.busy, egui::Button::new(t!("檢查新版本", "Check for updates"))).clicked() {
                self.mpv_check_update();
            }
            if self.upd.busy {
                ui.spinner();
            }
            let mut w = self.settings.mpv_update_weekly;
            if ui.checkbox(&mut w, t!("每週自動檢查", "Check weekly")).changed() {
                self.settings.mpv_update_weekly = w;
                self.settings.save();
            }
        });
        if !self.upd.status.is_empty() && self.upd.status != "auto" {
            ui.label(RichText::new(&self.upd.status).small());
        }
        if let Some((d, t)) = self.upd.progress {
            let frac = if t > 0 { d as f32 / t as f32 } else { 0.0 };
            ui.add(egui::ProgressBar::new(frac).text(format!("{:.0} / {:.0} MB", d as f64 / 1e6, t as f64 / 1e6)));
        }
        if let Some(rel) = self.upd.release.clone() {
            if !self.upd.ready {
                ui.horizontal(|ui| {
                    let label = if rel.size > 0 { tf!("下載並更新({:.0} MB)", "Download and update ({:.0} MB)", rel.size as f64 / 1e6) } else { t!("下載並更新", "Download and update").into() };
                    if ui.add_enabled(!self.upd.busy, egui::Button::new(label)).clicked() {
                        self.mpv_download_update();
                    }
                    ui.hyperlink_to(t!("發行頁面", "Release page"), &rel.page);
                });
            } else if ui.button(t!("立即重新啟動以套用", "Restart now to apply")).clicked() {
                let ctx = ui.ctx().clone();
                self.restart_app(&ctx);
            }
        }
        crate::settingswin::note(
            ui,
            t!("影片解碼由 libmpv(內含 FFmpeg)負責,是最大的攻擊面,建議定期更新。來源是 GitHub 上的 shinchiro/mpv-winbuild-cmake,下載後比對 GitHub 公布的 SHA-256;下次啟動時先確認新版能載入才換上,舊版保留為 libmpv-2.dll.old。", "Video decoding is done by libmpv (which includes FFmpeg), the largest attack surface, so update it regularly. It comes from shinchiro/mpv-winbuild-cmake on GitHub and is checked against the SHA-256 published there; on the next start the new version replaces the old one only after it loads successfully, and the old one is kept as libmpv-2.dll.old."),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions() {
        assert_eq!(local_git_hash("mpv v0.42.0-38-gbcde6b93c").as_deref(), Some("bcde6b93c"));
        assert_eq!(local_git_hash("mpv v0.42.0"), None);
        assert_eq!(parse_asset_name("mpv-dev-x86_64-20251130-git-bcde6b9.7z"), Some(("20251130".into(), "bcde6b9".into())));
        assert_eq!(parse_asset_name("mpv-dev-x86_64-v3-20251130-git-bcde6b9.7z"), None);
        assert_eq!(parse_asset_name("mpv-x86_64-20251130-git-bcde6b9.7z"), None);
        assert!(same_build("bcde6b93c", "bcde6b9"));
        assert!(!same_build("bcde6b93c", "aaaaaaa"));
        assert!(!same_build("", "bcde6b9"));
    }

    #[test]
    fn release_json() {
        let json = r#"{"tag_name":"20251130","assets":[
            {"name":"mpv-x86_64-20251130-git-bcde6b9.7z","browser_download_url":"https://github.com/x/y/a.7z"},
            {"name":"mpv-dev-x86_64-20251130-git-bcde6b9.7z","size":31000000,
             "browser_download_url":"https://github.com/shinchiro/mpv-winbuild-cmake/releases/download/20251130/mpv-dev-x86_64-20251130-git-bcde6b9.7z",
             "digest":"sha256:ABCDEF0123456789abcdef0123456789abcdef0123456789abcdef0123456789"}]}"#;
        let r = parse_release(json).unwrap();
        assert_eq!(r.git, "bcde6b9");
        assert_eq!(r.size, 31_000_000);
        assert_eq!(r.sha256.as_deref(), Some("abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789"));
        // 下載網址必須在 github.com/{REPO}/releases/download/<tag>/<asset>
        let bad = json.replace("https://github.com/shinchiro", "https://evil.example.com/shinchiro");
        assert!(parse_release(&bad).is_err());
        let other_repo = json.replace(REPO, "evil/mpv-winbuild-cmake");
        assert!(parse_release(&other_repo).is_err());
        let wrong_path = json.replace("/releases/download/", "/blob/main/");
        assert!(parse_release(&wrong_path).is_err());
        let wrong_file = json.replace("/20251130/mpv-dev-x86_64-20251130-git-bcde6b9.7z", "/20251130/other.7z");
        assert!(parse_release(&wrong_file).is_err());
        let traversal = json.replace("/20251130/mpv-dev", "/../../evil/mpv-dev");
        assert!(parse_release(&traversal).is_err());
        assert!(parse_release("{}").is_err());
    }

    #[test]
    fn download_host_validation() {
        assert!(valid_download_host("github.com"));
        assert!(valid_download_host("GITHUB.COM"));
        assert!(valid_download_host("objects.githubusercontent.com"));
        assert!(valid_download_host("release-assets.githubusercontent.com"));
        for bad in ["", "evil.com", "evil.github.com", "github.com.evil.com", "githubusercontent.com", ".githubusercontent.com", "evilgithubusercontent.com"] {
            assert!(!valid_download_host(bad), "{bad}");
        }
    }
}
