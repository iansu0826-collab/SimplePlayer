//! 「設定」視窗(分頁 + 可捲動),取代原本很長、視窗小時選不到的設定選單。
//! 外觀和「字幕樣式」「字幕翻譯設定」一樣用 egui 的視窗,浮在影片上、可拖曳。

use super::*;
use crate::features::clip_text;

#[derive(Clone, Copy, PartialEq, Default)]
pub enum SettingsTab {
    #[default]
    Play,
    Video,
    Audio,
    Window,
    Advanced,
}

impl SettingsTab {
    pub fn nth(n: usize) -> Self {
        Self::ALL.get(n).map(|(t, _)| *t).unwrap_or_default()
    }

    const ALL: [(SettingsTab, &'static str); 5] = [
        (SettingsTab::Play, "播放"),
        (SettingsTab::Video, "畫面"),
        (SettingsTab::Audio, "聲音"),
        (SettingsTab::Window, "視窗"),
        (SettingsTab::Advanced, "進階"),
    ];
}

/// 換頁的過渡:頁面(key)改變後約 0.18 秒內淡入、由下往上滑一點。回傳後照常畫內容即可
pub(crate) fn page_transition(ui: &mut egui::Ui, id: egui::Id, key: u64) {
    const SECS: f32 = 0.18;
    let now = ui.input(|i| i.time);
    let (last, since) = ui.data(|d| d.get_temp::<(u64, f64)>(id)).unwrap_or((key, f64::NEG_INFINITY));
    let since = if last != key { now } else { since };
    ui.data_mut(|d| d.insert_temp(id, (key, since)));
    let t = ((now - since) as f32 / SECS).clamp(0.0, 1.0);
    if t < 1.0 {
        let e = 1.0 - (1.0 - t).powi(3);
        ui.set_opacity(e);
        ui.add_space((1.0 - e) * 10.0);
        ui.ctx().request_repaint();
    }
}

pub(crate) fn section(ui: &mut egui::Ui, title: &str) {
    ui.add_space(6.0);
    ui.label(RichText::new(title).strong());
}

pub(crate) fn note(ui: &mut egui::Ui, text: impl Into<String>) {
    ui.add(egui::Label::new(RichText::new(text.into()).small().weak()).wrap());
}

fn warn(ui: &mut egui::Ui, text: impl Into<String>) {
    ui.add(egui::Label::new(RichText::new(text.into()).small().color(ACCENT)).wrap());
}

/// 登入狀態的選項(不使用 / 瀏覽器 / cookies.txt);有改變時回傳 true
fn cookie_choice(ui: &mut egui::Ui, id: &str, off_label: &str, mode: &mut String, file: &mut String) -> bool {
    let before = (mode.clone(), file.clone());
    ui.push_id(id, |ui| {
        ui.radio_value(mode, "off".to_string(), off_label);
        ui.radio_value(mode, "firefox".to_string(), "讀取 Firefox 的登入狀態");
        ui.radio_value(mode, "edge".to_string(), "讀取 Edge 的登入狀態");
        ui.radio_value(mode, "chrome".to_string(), "讀取 Chrome 的登入狀態");
        ui.radio_value(mode, "file".to_string(), "使用 cookies.txt 檔案");
        if mode == "file" {
            ui.horizontal(|ui| {
                let shown = if file.is_empty() { "(尚未選擇)".to_string() } else { clip_text(file, 40) };
                ui.label(RichText::new(shown).small());
                #[cfg(windows)]
                if ui.button("選擇…").clicked() {
                    if let Some(f) = rfd::FileDialog::new().add_filter("cookies", &["txt"]).pick_file() {
                        *file = f.to_string_lossy().into_owned();
                    }
                }
            });
            if !file.is_empty() && !Path::new(file.as_str()).is_file() {
                warn(ui, "找不到這個檔案。");
            }
        }
        if matches!(mode.as_str(), "chrome" | "edge") {
            note(ui, "新版 Chrome / Edge 會加密登入資料,常常讀不到;讀不到時請改用 Firefox,或用瀏覽器擴充功能匯出 cookies.txt。讀取時瀏覽器最好先關閉。");
        }
    });
    (mode.clone(), file.clone()) != before
}

/// 最上層顯示的模式說明
pub fn on_top_label(mode: &str) -> &'static str {
    match mode {
        "always" => "永遠最上層",
        "playing" => "播放時最上層",
        _ => "不置頂",
    }
}

impl App {
    /// 最上層顯示:依設定與播放狀態,只在需要改變時通知系統
    /// 介面大小:和設定不同時套用(egui 的縮放倍率)
    pub(crate) fn apply_ui_scale(&mut self, ctx: &egui::Context) {
        let want = self.settings.ui_scale;
        if (ctx.zoom_factor() - want).abs() > 1e-4 {
            // Ctrl + / - 是影片縮放,不讓 egui 拿去縮放介面
            ctx.options_mut(|o| o.zoom_with_keyboard = false);
            ctx.set_zoom_factor(want);
        }
    }

    pub(crate) fn apply_on_top(&mut self, ctx: &egui::Context) {
        // 迷你模式一律最上層
        let want = self.is_mini()
            || match self.settings.on_top.as_str() {
                "always" => true,
                "playing" => self.st.loaded && !self.st.paused,
                _ => false,
            };
        if self.on_top_applied != Some(want) {
            self.on_top_applied = Some(want);
            ctx.send_viewport_cmd(egui::ViewportCommand::WindowLevel(if want { egui::WindowLevel::AlwaysOnTop } else { egui::WindowLevel::Normal }));
        }
    }

    /// 控制列的置頂按鈕:不置頂 → 播放時 → 永遠 → 不置頂
    pub(crate) fn cycle_on_top(&mut self) {
        let next = match self.settings.on_top.as_str() {
            "off" => "playing",
            "playing" => "always",
            _ => "off",
        };
        self.settings.on_top = next.into();
        self.settings.save();
        self.osd(format!("視窗:{}", on_top_label(next)));
    }

    pub(crate) fn settings_window(&mut self, ctx: &egui::Context) {
        if !self.show_settings {
            return;
        }
        let mut open = true;
        let screen = ctx.content_rect();
        egui::Window::new("設定")
            .open(&mut open)
            // 第一次開啟時出現在右上角(之後記得使用者拖到的位置)
            .pivot(egui::Align2::RIGHT_TOP)
            .default_pos(screen.right_top() + Vec2::new(-12.0, 40.0))
            .resizable(true)
            .collapsible(false)
            .default_width(380.0)
            .default_height(460.0_f32.min(screen.height() - 80.0))
            .max_height((screen.height() - 40.0).max(160.0))
            .max_width((screen.width() - 24.0).max(240.0))
            .show(ctx, |ui| {
                ui.horizontal_wrapped(|ui| {
                    for (tab, label) in SettingsTab::ALL {
                        ui.selectable_value(&mut self.settings_tab, tab, label);
                    }
                });
                ui.separator();
                egui::ScrollArea::vertical().auto_shrink([false, true]).show(ui, |ui| {
                    ui.set_min_width(260.0);
                    page_transition(ui, egui::Id::unique("settings_page"), self.settings_tab as u64);
                    match self.settings_tab {
                        SettingsTab::Play => self.settings_play(ui),
                        SettingsTab::Video => self.settings_video(ui),
                        SettingsTab::Audio => self.settings_audio(ui),
                        SettingsTab::Window => self.settings_windowing(ui),
                        SettingsTab::Advanced => self.settings_advanced(ui),
                    }
                    ui.add_space(4.0);
                });
            });
        if !open {
            self.show_settings = false;
        }
    }

    fn settings_play(&mut self, ui: &mut egui::Ui) {
        section(ui, "播放完畢後");
        let mut ea = self.settings.end_action.clone();
        for (v, label) in [("stop", "停止"), ("next", "播放下一個"), ("loop", "單檔循環")] {
            ui.radio_value(&mut ea, v.to_string(), label);
        }
        if ea != self.settings.end_action {
            self.settings.end_action = ea;
            self.apply_loop();
            self.settings.save();
        }

        section(ui, "播放中再開啟其他檔案時");
        let mut om = self.settings.open_mode.clone();
        ui.radio_value(&mut om, "replace".to_string(), "在目前視窗播放(取代)").on_hover_text("交給已經開著的播放器,停止原本的影片改播新的");
        ui.radio_value(&mut om, "new_window".to_string(), "開新視窗播放")
            .on_hover_text("每次另開一個視窗;一次選取多個檔案開啟時,合併在同一個新視窗。\n每個視窗約多用 100~300 MB 記憶體");
        if om != self.settings.open_mode {
            self.settings.single_instance = om == "replace";
            self.settings.open_mode = om;
            self.settings.save();
        }
        note(ui, "從檔案總管點兩下影片、或「開啟檔案」時,如果已經有播放器開著。切換後立即生效。");

        section(ui, "章節");
        let mut co = self.settings.chapter_osd;
        if ui.checkbox(&mut co, "播放跨過章節時顯示名稱").changed() {
            self.settings.chapter_osd = co;
            self.settings.save();
        }

        section(ui, "略過片段(YouTube / Bilibili,SponsorBlock)");
        let mut en = self.settings.sponsor_enabled;
        if ui.checkbox(&mut en, "略過贊助、開頭、結尾等片段").changed() {
            self.settings.sponsor_enabled = en;
            self.settings.save();
            // 立即套用到正在播放的影片
            if let Some(p) = self.cur_path.clone() {
                self.sponsor_load(&p);
            }
        }
        if en {
            egui::Grid::new("sponsor_modes").num_columns(2).spacing([12.0, 4.0]).show(ui, |ui| {
                for c in crate::sponsor::CATS {
                    let (r, g, b) = c.color;
                    ui.horizontal(|ui| {
                        let (rect, _) = ui.allocate_exact_size(Vec2::splat(10.0), Sense::hover());
                        ui.painter().rect_filled(rect, 2.0, Color32::from_rgb(r, g, b));
                        ui.label(c.label);
                    });
                    let modes = crate::sponsor::modes(c.key);
                    let cur = self.sponsor_mode(c.key).to_string();
                    let mut sel = cur.clone();
                    let text = modes.iter().find(|(m, _)| *m == cur).map(|(_, l)| *l).unwrap_or("");
                    egui::ComboBox::from_id_salt(("sponsor_mode", c.key)).selected_text(text).width(170.0).show_ui(ui, |ui| {
                        for (m, l) in modes {
                            ui.selectable_value(&mut sel, m.to_string(), *l);
                        }
                    });
                    if sel != cur {
                        if sel == c.default_mode {
                            self.settings.sponsor_modes.remove(c.key);
                        } else {
                            self.settings.sponsor_modes.insert(c.key.to_string(), sel);
                        }
                        self.settings.save();
                    }
                    ui.end_row();
                }
            });
            note(ui, "G:略過目前片段 / 復原剛才的自動略過;Shift+G:跳到精華。片段由 SponsorBlock(YouTube)與 BilibiliSponsorBlock 社群提交,查詢時只送出影片 ID 雜湊的前 4 碼;Bilibili 有片段時另外向 Bilibili 查詢分 P 資訊。也支援 yt-dlp 下載、檔名含 [影片ID] 的本機檔案(長度相符才略過)。Bilibili 的資料量比 YouTube 少很多。");
        }
    }

    fn settings_video(&mut self, ui: &mut egui::Ui) {
        section(ui, "解碼方式");
        let mut hw = self.settings.hwdec.clone();
        for (v, label) in [("auto", "自動"), ("nvdec", "NVIDIA NVDEC"), ("intel", "Intel Quick Sync (QSV)"), ("d3d11va", "AMD / 通用 D3D11VA"), ("no", "軟體解碼")] {
            ui.radio_value(&mut hw, v.to_string(), label);
        }
        if hw != self.settings.hwdec {
            self.settings.hwdec = hw;
            self.apply_hwdec();
            self.settings.save();
        }
        let cur = self.hwdec_cur.clone();
        note(ui, format!("目前使用:{}", hwdec_label(&cur)));
        if self.st.loaded && self.settings.hwdec != "no" && (cur.is_empty() || cur == "no") {
            warn(ui, "這支影片沒有用到硬體解碼:可能是編碼格式或顯示卡不支援,或驅動程式過舊。");
        }

        self.video_opts_ui(ui);
        self.screenshot_settings_ui(ui);

        section(ui, "畫面插幀(實驗性)");
        let mut ip = self.settings.interpolation;
        if ui.checkbox(&mut ip, "開啟插幀").on_hover_text("以 display-resample + 幀混合平滑 24/30fps 影片").changed() {
            self.settings.interpolation = ip;
            self.apply_interpolation();
            self.settings.save();
        }
        note(ui, "把相鄰畫格混合,讓 24 / 30 fps 影片在高更新率螢幕上的節奏均勻(減少一頓一頓);不會產生新的動作畫面。");
        if self.settings.interpolation {
            let mut hz = self.settings.display_hz;
            let auto_label = match self.detected_hz {
                Some(d) => format!("自動({d:.2} Hz)"),
                None => "自動(偵測不到,用 60 Hz)".to_string(),
            };
            ui.horizontal(|ui| {
                ui.label("螢幕更新率");
                let shown = if hz == 0.0 { auto_label.clone() } else { format!("{hz} Hz") };
                egui::ComboBox::from_id_salt("display_hz").selected_text(shown).width(170.0).height(300.0).show_ui(ui, |ui| {
                    ui.selectable_value(&mut hz, 0.0, auto_label.clone());
                    for v in [48.0, 50.0, 59.94, 60.0, 72.0, 75.0, 80.0, 85.0, 90.0, 100.0, 119.88, 120.0, 144.0, 155.0, 165.0, 170.0, 175.0, 180.0, 200.0, 240.0, 280.0, 300.0, 360.0, 480.0] {
                        ui.selectable_value(&mut hz, v, format!("{v} Hz"));
                    }
                });
            });
            ui.horizontal(|ui| {
                ui.label("自訂");
                let mut custom = if hz > 0.0 { hz } else { self.effective_hz() };
                if ui.add(egui::DragValue::new(&mut custom).range(24.0..=500.0).speed(0.5).max_decimals(3).suffix(" Hz")).on_hover_text("拖曳或點兩下輸入數值").changed() {
                    hz = custom;
                }
            });
            if (hz - self.settings.display_hz).abs() > 1e-6 {
                self.settings.display_hz = hz;
                self.apply_interpolation();
                self.settings.save();
            }
            note(ui, format!("目前使用 {:.2} Hz;請設成與螢幕實際更新率相同(建議用「自動」)", self.effective_hz()));
        }

        section(ui, "相容性");
        let mut cr = self.settings.compat_render;
        if ui.checkbox(&mut cr, "相容渲染模式").on_hover_text("畫面出現破圖、黑畫面或花紋時開啟(關閉進階縮放演算法)").changed() {
            self.settings.compat_render = cr;
            if self.mpv.set_str("gpu-dumb-mode", if cr { "yes" } else { "no" }) {
                self.redraw.store(true, Ordering::Release);
                self.osd(if cr { "相容渲染模式: 開" } else { "相容渲染模式: 關" });
            } else {
                self.osd("此設定重新啟動後生效");
            }
            self.settings.save();
        }
        note(ui, "畫面出現破圖、黑畫面或花紋時開啟。");
    }

    fn settings_audio(&mut self, ui: &mut egui::Ui) {
        section(ui, "音量平衡");
        let mut an = self.settings.audio_norm.clone();
        ui.radio_value(&mut an, "off".to_string(), "關閉");
        ui.radio_value(&mut an, "youtube".to_string(), "YouTube 標準音量(-14 LUFS)").on_hover_text("即時響度正規化,讓不同影片的音量接近 YouTube 的標準");
        ui.radio_value(&mut an, "night".to_string(), "夜間模式(縮小大小聲差距)");
        if an != self.settings.audio_norm {
            self.settings.audio_norm = an;
            self.apply_af();
            self.settings.save();
            let label = match self.settings.audio_norm.as_str() {
                "youtube" => "YouTube 標準音量",
                "night" => "夜間模式",
                _ => "關閉",
            };
            self.osd(format!("音量平衡: {label}"));
        }
        note(ui, "YouTube 標準音量:依影片的整體響度自動調整,不同影片聽起來差不多大聲。");
        self.audio_settings_ui(ui);
    }

    fn settings_windowing(&mut self, ui: &mut egui::Ui) {
        section(ui, "介面大小");
        let mut sc = self.settings.ui_scale;
        ui.horizontal_wrapped(|ui| {
            for v in [0.9f32, 1.0, 1.1, 1.25, 1.5, 1.75, 2.0] {
                ui.selectable_value(&mut sc, v, format!("{:.0}%", v * 100.0));
            }
        });
        if (sc - self.settings.ui_scale).abs() > 1e-4 {
            self.settings.ui_scale = sc;
            self.settings.save();
        }
        note(ui, "控制列、選單、設定視窗等文字與按鈕的大小(不影響字幕;字幕大小在「字幕樣式」調整)。");

        section(ui, "最上層顯示");
        let mut ot = self.settings.on_top.clone();
        for v in ["off", "playing", "always"] {
            ui.radio_value(&mut ot, v.to_string(), on_top_label(v));
        }
        if ot != self.settings.on_top {
            self.settings.on_top = ot;
            self.settings.save();
        }
        note(ui, "播放時最上層:播放中蓋在其他視窗上面,暫停或停止後恢復一般。控制列的圖釘按鈕也能切換。");

        section(ui, "全螢幕");
        let mut fa = self.settings.fs_animation;
        if ui.checkbox(&mut fa, "全螢幕轉場動畫").changed() {
            self.settings.fs_animation = fa;
            self.settings.save();
        }

        section(ui, "系統整合");
        let mut mc = self.settings.media_controls;
        if ui.checkbox(&mut mc, "系統媒體控制").changed() {
            self.settings.media_controls = mc;
            self.settings.save();
        }
        note(ui, "在 Windows 的媒體面板(音量浮動視窗、Win11 快速設定)與鎖定畫面顯示標題、縮圖與進度;播放器在背景時,鍵盤與耳機的媒體鍵也能控制。關閉後媒體鍵只在播放器視窗在前景時有效。");
        let mut tp = self.settings.taskbar_progress;
        if ui.checkbox(&mut tp, "工作列圖示顯示播放進度").changed() {
            self.settings.taskbar_progress = tp;
            self.settings.save();
        }
        note(ui, "播放中為綠色、暫停為黃色、載入中為跑馬燈、出錯為紅色。滑鼠移到工作列圖示上時,縮圖下方另有上一個 / 播放暫停 / 下一個按鈕。");
    }

    fn settings_advanced(&mut self, ui: &mut egui::Ui) {
        section(ui, "繪圖後端(重新啟動後生效)");
        let mut rb = self.settings.render_backend.clone();
        ui.radio_value(&mut rb, "d3d11".to_string(), "Direct3D 11(ANGLE,建議)").on_hover_text("AMD / Intel 顯示卡可以直通硬體解碼,效率最好");
        ui.radio_value(&mut rb, "opengl".to_string(), "OpenGL").on_hover_text("Direct3D 11 有問題時使用;NVIDIA 在此模式也能直通硬體解碼");
        if rb != self.settings.render_backend {
            self.settings.render_backend = rb;
            self.settings.save();
        }
        let now = if self.is_angle {
            "Direct3D 11(ANGLE)"
        } else if self.gl_version.starts_with("OpenGL ES") {
            "OpenGL ES"
        } else {
            "OpenGL"
        };
        note(ui, format!("目前:{now}\n{}", self.gl_renderer));
        let want_angle = self.settings.render_backend == "d3d11";
        if want_angle && !self.is_angle && cfg!(windows) && !angle_available() {
            warn(ui, "找不到 libEGL.dll / libGLESv2.dll(ANGLE),請重新執行 build.bat 下載。");
        } else if want_angle != self.is_angle && ui.button("立即重新啟動以套用").clicked() {
            let ctx = ui.ctx().clone();
            self.restart_app(&ctx);
        }

        self.mpv_update_ui(ui);

        section(ui, "Bilibili 登入");
        let (mut m, mut f) = (self.settings.bili_cookies.clone(), self.settings.bili_cookies_file.clone());
        if cookie_choice(ui, "bili", "不使用(最高 720p、沒有 CC 字幕)", &mut m, &mut f) {
            self.settings.bili_cookies = m;
            self.settings.bili_cookies_file = f;
            self.bili_cookie_failed = false;
            self.settings.save();
        }
        note(ui, "只用在 Bilibili 網址:登入後可播放 1080p 以上(大會員可再更高)與 CC / AI 字幕。播放器會把登入狀態交給 yt-dlp 讀取,不會另外儲存或傳送到其他地方。");
        note(ui, "下一部影片開始生效(正在播的請重新開啟)。");

        section(ui, "YouTube 登入");
        let (mut m, mut f) = (self.settings.yt_cookies.clone(), self.settings.yt_cookies_file.clone());
        if cookie_choice(ui, "yt", "不使用", &mut m, &mut f) {
            self.settings.yt_cookies = m;
            self.settings.yt_cookies_file = f;
            self.yt_cookie_failed = false;
            self.settings.save();
            self.cancel_prefetch(); // 預先解析的結果是用舊設定取得的
        }
        note(ui, "只用在 YouTube 網址(含 YouTube Music 與播放清單匯入):YouTube 顯示「Sign in to confirm you're not a bot」而無法播放時使用。播放器會把登入狀態交給 yt-dlp 讀取,不會另外儲存或傳送到其他地方。");
        if self.settings.yt_cookies != "off" {
            warn(ui, "yt-dlp 官方提醒:用帳號的登入狀態讀取 YouTube,帳號有可能被 YouTube 標記。建議用不重要的帳號登入。");
        }
        note(ui, "下一部影片開始生效(正在播的請重新開啟)。");

        if cfg!(windows) {
            section(ui, "瀏覽器擴充功能");
            let reg = crate::native_host::is_registered();
            note(
                ui,
                if reg {
                    "狀態:已啟用(支援 Chrome / Edge / Brave 等 Chromium 瀏覽器)"
                } else {
                    "狀態:尚未啟用"
                },
            );
            ui.horizontal_wrapped(|ui| {
                let label = if reg { "重新註冊連結" } else { "啟用瀏覽器擴充功能連結" };
                if ui.button(label).clicked() {
                    match crate::native_host::register() {
                        Ok(_) => self.osd("已啟用瀏覽器擴充功能連結"),
                        Err(e) => self.error = Some(e),
                    }
                }
                if reg && ui.button("停用連結").clicked() {
                    let _ = crate::native_host::unregister();
                    self.osd("已停用瀏覽器擴充功能連結");
                }
                if let Some(dir) = crate::native_host::extension_dir() {
                    if ui.button("開啟擴充功能資料夾").on_hover_text("在檔案總管開啟 browser-extension 資料夾,供瀏覽器載入未封裝項目").clicked() {
                        crate::native_host::open_folder(&dir);
                    }
                }
            });
            note(ui, "在瀏覽器載入 browser-extension 擴充功能並啟用連結後,對著 YouTube 或 Bilibili 影片按右鍵即可直接於本播放器開啟。");
        }

        section(ui, "維護");
        if self.ytdlp.is_some() && ui.button("更新 yt-dlp").on_hover_text("YouTube 改版導致無法播放時使用").clicked() {
            let ctx = ui.ctx().clone();
            self.update_ytdlp(&ctx);
        }
        if cfg!(windows) && ui.button("設為預設播放器…").clicked() {
            self.make_default();
        }
        if ui.button("清除續播記錄").clicked() {
            self.resume.clear();
            self.osd("已清除續播記錄");
        }
    }
}
