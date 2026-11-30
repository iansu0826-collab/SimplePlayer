//! 字幕時間軸校正。
//! - 一般延遲:±0.1 / ±0.5 / ±1 秒
//! - 對齊:「下一句 / 上一句在現在出現」(mpv 的 sub-step,Ctrl+Shift+→ / ←)、「目前這句從現在開始」
//! - 兩點校正:幀率不同的字幕會越來越不準(只調延遲,開頭對了結尾就錯)。在前段和後段各對齊一次並
//!   「記下校正點」,用兩組(字幕檔時間 → 實際應出現的時間)解出速度與偏移:
//!   顯示時間 = 字幕檔時間 × sub-speed + sub-delay
//! - 雙語字幕的第二條軌(secondary-sub-delay)跟著同步
//! - 可以把校正結果另存成新的 SRT

use super::*;

/// 一個校正點:字幕檔裡的時間 → 實際應該出現的時間
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SyncPoint {
    pub file_t: f64,
    pub video_t: f64,
}

/// 兩個校正點 → (速度, 偏移)。兩點太近或結果不合理時回傳 None
pub fn solve(a: SyncPoint, b: SyncPoint) -> Option<(f64, f64)> {
    let ds = b.file_t - a.file_t;
    if ds.abs() < 30.0 {
        return None; // 兩點至少相隔 30 秒,誤差才不會被放大
    }
    let speed = (b.video_t - a.video_t) / ds;
    if !speed.is_finite() || !(0.8..=1.25).contains(&speed) {
        return None;
    }
    let delay = a.video_t - a.file_t * speed;
    Some((speed, delay))
}

/// 字幕檔裡的時間 → 實際顯示的時間(mpv 的 sub-start 是字幕檔裡的時間,不含延遲與速度)
pub fn to_display_time(file_t: f64, speed: f64, delay: f64) -> f64 {
    file_t * speed + delay
}

#[derive(Default)]
pub struct SyncState {
    pub open: bool,
    pub points: [Option<SyncPoint>; 2],
    pub speed: f64,
}

impl App {
    fn sub_speed(&self) -> f64 {
        self.mpv.get_f64("sub-speed").filter(|v| v.is_finite() && *v > 0.0).unwrap_or(1.0)
    }

    /// 設定字幕延遲(雙語字幕的第二條軌一起)
    pub(crate) fn set_sub_delay(&mut self, v: f64) {
        let v = (v * 1000.0).round() / 1000.0;
        self.mpv.set_f64("sub-delay", v);
        self.mpv.set_f64("secondary-sub-delay", v);
        self.sub_delay = v;
    }

    pub(crate) fn nudge_sub_delay(&mut self, d: f64) {
        self.set_sub_delay(self.sub_delay + d);
        self.osd(tf!("字幕延遲 {:+.2} 秒", "Subtitle delay {:+.2} s", self.sub_delay));
    }

    /// 下一句(dir=1)/ 上一句(dir=-1)在現在出現
    pub(crate) fn sub_step_align(&mut self, dir: i32) {
        if !self.st.loaded || self.sid == "no" {
            self.osd(t!("沒有開啟字幕", "No subtitles open"));
            return;
        }
        if self.mpv.command(&["sub-step", &dir.to_string()]).is_ok() {
            // sub-delay 由屬性事件更新;第二條軌要自己跟上
            if let Some(d) = self.mpv.get_f64("sub-delay") {
                self.sub_delay = d;
                self.mpv.set_f64("secondary-sub-delay", d);
            }
            self.osd(tf!("{}在現在出現(字幕延遲 {:+.2} 秒)", "{} appears now (subtitle delay {:+.2} s)", if dir > 0 { t!("下一句", "Next line") } else { t!("上一句", "Previous line") }, self.sub_delay));
        }
    }

    /// 目前顯示的這句改成從現在開始
    pub(crate) fn sub_align_current(&mut self) {
        let Some(start) = self.mpv.get_f64("sub-start").filter(|v| v.is_finite()) else {
            self.osd(t!("畫面上現在沒有字幕", "No subtitle on screen right now"));
            return;
        };
        let d = self.st.pos - to_display_time(start, self.sub_speed(), self.sub_delay);
        self.set_sub_delay(self.sub_delay + d);
        self.osd(tf!("目前這句改成從現在開始(字幕延遲 {:+.2} 秒)", "The current line now starts here (subtitle delay {:+.2} s)", self.sub_delay));
    }

    /// 記下校正點:目前顯示的這句「現在的位置是對的」
    pub(crate) fn sub_mark_point(&mut self, i: usize) {
        let Some(start) = self.mpv.get_f64("sub-start").filter(|v| v.is_finite()) else {
            self.osd(t!("請在畫面上有字幕、而且和聲音對齊時按", "Press while a subtitle is on screen and in sync with the audio"));
            return;
        };
        let p = SyncPoint { file_t: start, video_t: to_display_time(start, self.sub_speed(), self.sub_delay) };
        self.sync.points[i] = Some(p);
        self.osd(tf!("已記下校正點 {}:{}", "Sync point {} recorded: {}", i + 1, fmt_time(p.video_t)));
    }

    pub(crate) fn sub_apply_two_point(&mut self) {
        let (Some(a), Some(b)) = (self.sync.points[0], self.sync.points[1]) else { return };
        match solve(a, b) {
            Some((speed, delay)) => {
                self.mpv.set_f64("sub-speed", speed);
                self.set_sub_delay(delay);
                self.sync.speed = speed;
                self.osd(tf!("已校正:速度 ×{speed:.4},延遲 {delay:+.2} 秒", "Corrected: speed ×{speed:.4}, delay {delay:+.2} s"));
            }
            None => self.osd(t!("兩個校正點要相隔 30 秒以上,而且速度差異在 ±20% 以內", "The two sync points must be at least 30 s apart, with a speed difference within ±20%")),
        }
    }

    pub(crate) fn sub_sync_reset(&mut self) {
        self.mpv.set_f64("sub-speed", 1.0);
        self.set_sub_delay(0.0);
        self.sync.points = [None, None];
        self.sync.speed = 1.0;
        self.osd(t!("字幕時間已重設", "Subtitle timing reset"));
    }

    /// 把目前的字幕(SRT / VTT)套用校正後另存
    fn sub_save_synced(&mut self) {
        let Some(t) = self.tracks.iter().find(|t| t.kind == "sub" && t.id.to_string() == self.sid).cloned() else { return };
        let src = PathBuf::from(&t.external_filename);
        let Some(text) = subs::read_sub_text(&src) else {
            self.osd(t!("只能另存外部的 SRT / VTT 字幕", "Only external SRT / VTT subtitles can be saved"));
            return;
        };
        let cues = subs::parse_srt_cues(&text);
        if cues.is_empty() {
            self.osd(t!("只能另存外部的 SRT / VTT 字幕", "Only external SRT / VTT subtitles can be saved"));
            return;
        }
        let (speed, delay) = (self.sub_speed(), self.sub_delay);
        let shifted: Vec<subs::Cue> = cues
            .into_iter()
            .map(|c| subs::Cue { start: (c.start * speed + delay).max(0.0), end: (c.end * speed + delay).max(0.0), text: c.text })
            .filter(|c| c.end > 0.0)
            .collect();
        let out = subs::write_srt(&shifted);
        #[cfg(windows)]
        {
            let dir = self.cur_path.as_ref().filter(|p| !is_url_path(p)).and_then(|p| p.parent().map(Path::to_path_buf));
            let stem = self.cur_path.as_ref().and_then(|p| p.file_stem()).map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "subtitle".into());
            let mut dlg = rfd::FileDialog::new().add_filter(t!("SRT 字幕", "SRT subtitles"), &["srt"]).set_file_name(format!("{stem}.synced.srt"));
            if let Some(d) = dir {
                dlg = dlg.set_directory(d);
            }
            if let Some(f) = dlg.save_file() {
                match std::fs::write(&f, out.as_bytes()) {
                    Ok(()) => self.osd(t!("已另存校正後的字幕", "Corrected subtitles saved")),
                    Err(e) => self.osd(tf!("存檔失敗:{e}", "Save failed: {e}")),
                }
            }
        }
        #[cfg(not(windows))]
        let _ = out;
    }

    pub(crate) fn sub_sync_window(&mut self, ctx: &egui::Context) {
        if !self.sync.open {
            return;
        }
        let mut open = true;
        let screen = ctx.content_rect();
        let speed = self.sub_speed();
        let mut act: Option<&str> = None;
        egui::Window::new(t!("字幕時間調整", "Subtitle timing"))
            .open(&mut open)
            .pivot(Align2::RIGHT_TOP)
            .default_pos(screen.right_top() + Vec2::new(-12.0, 40.0))
            .resizable(false)
            .show(ctx, |ui| {
                ui.label(RichText::new(tf!("字幕延遲 {:+.2} 秒  ·  速度 ×{speed:.4}", "Subtitle delay {:+.2} s  ·  speed ×{speed:.4}", self.sub_delay)).strong());
                ui.horizontal(|ui| {
                    for (label, d) in [("-1", -1.0), ("-0.5", -0.5), ("-0.1", -0.1), ("+0.1", 0.1), ("+0.5", 0.5), ("+1", 1.0)] {
                        if ui.button(label).clicked() {
                            self.nudge_sub_delay(d);
                        }
                    }
                });
                ui.label(RichText::new(t!("負數 = 字幕提早出現,正數 = 延後", "Negative = subtitles earlier, positive = later")).small().weak());
                ui.separator();
                ui.label(RichText::new(t!("聽到台詞開始時按:", "Press when you hear a line start:")).strong());
                ui.horizontal(|ui| {
                    if ui.button(t!("上一句在現在出現", "Previous line appears now")).on_hover_text("Ctrl+Shift+←").clicked() {
                        act = Some("prev");
                    }
                    if ui.button(t!("下一句在現在出現", "Next line appears now")).on_hover_text("Ctrl+Shift+→").clicked() {
                        act = Some("next");
                    }
                });
                if ui.button(t!("目前這句從現在開始", "Current line starts now")).on_hover_text(t!("字幕比聲音早出現時用", "Use when subtitles appear before the audio")).clicked() {
                    act = Some("cur");
                }
                ui.separator();
                ui.label(RichText::new(t!("兩點校正(越後面越不準時)", "Two-point correction (when it drifts further later on)")).strong());
                ui.label(
                    RichText::new(t!("1. 在影片前段用上面的按鈕對齊,畫面上有字幕時按「記下 1」\n2. 跳到後段再對齊一次,按「記下 2」\n3. 按「套用」:自動算出速度與延遲", "1. Align near the start with the buttons above, then press 'Mark 1' while a subtitle is on screen\n2. Jump near the end, align again and press 'Mark 2'\n3. Press 'Apply' to compute the speed and delay"))
                        .small(),
                );
                ui.horizontal(|ui| {
                    for (i, pt) in self.sync.points.iter().enumerate() {
                        let label = match pt {
                            Some(p) => tf!("記下 {}({})", "Mark {} ({})", i + 1, fmt_time(p.video_t)),
                            None => tf!("記下 {}", "Mark {}", i + 1),
                        };
                        if ui.button(label).clicked() {
                            act = Some(if i == 0 { "mark0" } else { "mark1" });
                        }
                    }
                    let ready = self.sync.points.iter().all(Option::is_some);
                    if ui.add_enabled(ready, egui::Button::new(t!("套用", "Apply"))).clicked() {
                        act = Some("apply");
                    }
                });
                ui.separator();
                ui.horizontal(|ui| {
                    if ui.button(t!("全部重設", "Reset all")).clicked() {
                        act = Some("reset");
                    }
                    if ui.button(t!("另存校正後的字幕…", "Save corrected subtitles…")).on_hover_text(t!("把目前的 SRT / VTT 字幕套用延遲與速度後存成新檔", "Save the current SRT / VTT subtitles with the delay and speed applied as a new file")).clicked() {
                        act = Some("save");
                    }
                });
            });
        if !open {
            self.sync.open = false;
        }
        match act {
            Some("prev") => self.sub_step_align(-1),
            Some("next") => self.sub_step_align(1),
            Some("cur") => self.sub_align_current(),
            Some("mark0") => self.sub_mark_point(0),
            Some("mark1") => self.sub_mark_point(1),
            Some("apply") => self.sub_apply_two_point(),
            Some("reset") => self.sub_sync_reset(),
            Some("save") => self.sub_save_synced(),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_point_solution() {
        // 25 fps 的字幕放在 23.976 fps 的影片上:越後面差越多
        let speed = 25.0 / 23.976;
        let delay = 1.5;
        let p = |s: f64| SyncPoint { file_t: s, video_t: s * speed + delay };
        let (sp, d) = solve(p(60.0), p(3000.0)).unwrap();
        assert!((sp - speed).abs() < 1e-9 && (d - delay).abs() < 1e-9);
        // 順序反過來也一樣
        let (sp2, _) = solve(p(3000.0), p(60.0)).unwrap();
        assert!((sp2 - speed).abs() < 1e-9);
    }

    #[test]
    fn rejects_bad_points() {
        let a = SyncPoint { file_t: 100.0, video_t: 100.0 };
        assert!(solve(a, SyncPoint { file_t: 110.0, video_t: 111.0 }).is_none()); // 太近
        assert!(solve(a, SyncPoint { file_t: 1100.0, video_t: 2100.0 }).is_none()); // 速度不合理
    }

    #[test]
    fn display_time() {
        assert_eq!(to_display_time(100.0, 1.0, 2.0), 102.0);
        assert!((to_display_time(100.0, 1.25, -5.0) - 120.0).abs() < 1e-9);
    }
}
