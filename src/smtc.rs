//! 系統媒體傳輸控制(SMTC):Windows 的媒體面板(Win10 音量浮動視窗 / Win11 快速設定)、
//! 鍵盤與耳機的媒體鍵(播放器在背景時也有效)、鎖定畫面。
//! 顯示標題、縮圖與時間軸;使用者按下按鈕或拖動進度時,透過 channel 交給主迴圈。

use crate::winhook::MediaCmd;
use std::sync::mpsc::Sender;
use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SmtcEvent {
    Cmd(MediaCmd),
    /// 從媒體面板拖動進度(秒)
    Seek(f64),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Closed,
    Playing,
    Paused,
}

pub enum Thumbnail<'a> {
    Url(&'a str),
    Png(&'a [u8]),
    None,
}

/// 秒 → WinRT TimeSpan(100 奈秒為單位)
pub fn ticks(secs: f64) -> i64 {
    if secs.is_finite() && secs > 0.0 {
        (secs.min(1e9) * 10_000_000.0) as i64
    } else {
        0
    }
}

#[cfg(windows)]
mod imp {
    use super::*;
    use windows::core::{factory, HSTRING};
    use windows::Foundation::{TimeSpan, TypedEventHandler, Uri};
    use windows::Media::{
        MediaPlaybackStatus, MediaPlaybackType, PlaybackPositionChangeRequestedEventArgs, SystemMediaTransportControls,
        SystemMediaTransportControlsButton, SystemMediaTransportControlsButtonPressedEventArgs,
        SystemMediaTransportControlsTimelineProperties,
    };
    use windows::Storage::Streams::{DataWriter, InMemoryRandomAccessStream, RandomAccessStreamReference};
    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::WinRT::ISystemMediaTransportControlsInterop;

    pub struct Smtc {
        c: SystemMediaTransportControls,
        tokens: (i64, i64),
    }

    impl Smtc {
        pub fn new(hwnd: isize, tx: Sender<SmtcEvent>, wake: Arc<dyn Fn() + Send + Sync>) -> Result<Self, String> {
            let e = |e: windows::core::Error| e.message().to_string();
            let interop = factory::<SystemMediaTransportControls, ISystemMediaTransportControlsInterop>().map_err(e)?;
            let c: SystemMediaTransportControls = unsafe { interop.GetForWindow(HWND(hwnd as *mut _)) }.map_err(e)?;
            c.SetIsEnabled(true).map_err(e)?;
            for f in [
                SystemMediaTransportControls::SetIsPlayEnabled,
                SystemMediaTransportControls::SetIsPauseEnabled,
                SystemMediaTransportControls::SetIsStopEnabled,
            ] {
                f(&c, true).map_err(e)?;
            }
            let (tx2, wake2) = (tx.clone(), wake.clone());
            let t1 = c
                .ButtonPressed(&TypedEventHandler::<SystemMediaTransportControls, SystemMediaTransportControlsButtonPressedEventArgs>::new(
                    move |_, args| {
                        if let Some(args) = args.as_ref() {
                            let cmd = match args.Button()? {
                                SystemMediaTransportControlsButton::Play => Some(MediaCmd::Play),
                                SystemMediaTransportControlsButton::Pause => Some(MediaCmd::Pause),
                                SystemMediaTransportControlsButton::Stop => Some(MediaCmd::Stop),
                                SystemMediaTransportControlsButton::Next => Some(MediaCmd::Next),
                                SystemMediaTransportControlsButton::Previous => Some(MediaCmd::Prev),
                                _ => None,
                            };
                            if let Some(cmd) = cmd {
                                let _ = tx.send(SmtcEvent::Cmd(cmd));
                                wake();
                            }
                        }
                        Ok(())
                    },
                ))
                .map_err(e)?;
            let t2 = c
                .PlaybackPositionChangeRequested(&TypedEventHandler::<SystemMediaTransportControls, PlaybackPositionChangeRequestedEventArgs>::new(
                    move |_, args| {
                        if let Some(args) = args.as_ref() {
                            let secs = args.RequestedPlaybackPosition()?.Duration as f64 / 10_000_000.0;
                            if secs.is_finite() && secs >= 0.0 {
                                let _ = tx2.send(SmtcEvent::Seek(secs));
                                wake2();
                            }
                        }
                        Ok(())
                    },
                ))
                .map_err(e)?;
            Ok(Self { c, tokens: (t1, t2) })
        }

        pub fn set_status(&self, s: Status) {
            let v = match s {
                Status::Closed => MediaPlaybackStatus::Closed,
                Status::Playing => MediaPlaybackStatus::Playing,
                Status::Paused => MediaPlaybackStatus::Paused,
            };
            let _ = self.c.SetPlaybackStatus(v);
        }

        pub fn set_nav(&self, prev: bool, next: bool) {
            let _ = self.c.SetIsPreviousEnabled(prev);
            let _ = self.c.SetIsNextEnabled(next);
        }

        /// 標題、副標題(資料夾 / 網站)與縮圖
        pub fn set_meta(&self, title: &str, subtitle: &str, thumb: Thumbnail) {
            let r: windows::core::Result<()> = (|| {
                let d = self.c.DisplayUpdater()?;
                d.ClearAll()?;
                d.SetType(MediaPlaybackType::Video)?;
                let v = d.VideoProperties()?;
                v.SetTitle(&HSTRING::from(title))?;
                v.SetSubtitle(&HSTRING::from(subtitle))?;
                match thumb {
                    Thumbnail::Url(u) => d.SetThumbnail(&RandomAccessStreamReference::CreateFromUri(&Uri::CreateUri(&HSTRING::from(u))?)?)?,
                    Thumbnail::Png(bytes) => {
                        let stream = InMemoryRandomAccessStream::new()?;
                        let w = DataWriter::CreateDataWriter(&stream)?;
                        w.WriteBytes(bytes)?;
                        w.StoreAsync()?.join()?;
                        w.DetachStream()?;
                        stream.Seek(0)?;
                        d.SetThumbnail(&RandomAccessStreamReference::CreateFromStream(&stream)?)?;
                    }
                    Thumbnail::None => {}
                }
                d.Update()
            })();
            if let Err(e) = r {
                crate::dbg_t(&format!("smtc: set_meta failed: {}", e.message()));
            }
        }

        pub fn set_timeline(&self, pos: f64, dur: f64) {
            let r: windows::core::Result<()> = (|| {
                let t = SystemMediaTransportControlsTimelineProperties::new()?;
                let end = TimeSpan { Duration: ticks(dur) };
                t.SetStartTime(TimeSpan { Duration: 0 })?;
                t.SetMinSeekTime(TimeSpan { Duration: 0 })?;
                t.SetEndTime(end)?;
                t.SetMaxSeekTime(end)?;
                t.SetPosition(TimeSpan { Duration: ticks(pos.min(dur.max(0.0))) })?;
                self.c.UpdateTimelineProperties(&t)
            })();
            if let Err(e) = r {
                crate::dbg_t(&format!("smtc: set_timeline failed: {}", e.message()));
            }
        }
    }

    impl Drop for Smtc {
        fn drop(&mut self) {
            let _ = self.c.RemoveButtonPressed(self.tokens.0);
            let _ = self.c.RemovePlaybackPositionChangeRequested(self.tokens.1);
            let _ = self.c.DisplayUpdater().and_then(|d| d.ClearAll().and_then(|_| d.Update()));
            let _ = self.c.SetPlaybackStatus(MediaPlaybackStatus::Closed);
            let _ = self.c.SetIsEnabled(false);
        }
    }
}

#[cfg(not(windows))]
mod imp {
    use super::*;
    pub struct Smtc;
    impl Smtc {
        pub fn new(_hwnd: isize, _tx: Sender<SmtcEvent>, _wake: Arc<dyn Fn() + Send + Sync>) -> Result<Self, String> {
            Err("not supported".into())
        }
        pub fn set_status(&self, _s: Status) {}
        pub fn set_nav(&self, _prev: bool, _next: bool) {}
        pub fn set_meta(&self, _title: &str, _subtitle: &str, _thumb: Thumbnail) {}
        pub fn set_timeline(&self, _pos: f64, _dur: f64) {}
    }
}

pub use imp::Smtc;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timespan_ticks() {
        assert_eq!(ticks(1.5), 15_000_000);
        assert_eq!(ticks(-3.0), 0);
        assert_eq!(ticks(f64::NAN), 0);
        assert_eq!(ticks(f64::INFINITY), 0);
    }
}
