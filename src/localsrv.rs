//! 只聽 127.0.0.1 的本機引擎(llama-server、whisper-server)的共同管理:
//! 需要時啟動、設定不同就重啟、閒置 5 分鐘關閉、播放器結束或當掉時一起結束。

use crate::dbg_t;
use crate::util::now_ms;
use std::process::{Child, Command};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex, Once};
use std::time::Duration;

/// 閒置多久關閉(釋放記憶體與顯示卡記憶體)
const IDLE_STOP: Duration = Duration::from_secs(300);

/// 執行中的引擎程式。放進 Job Object:播放器結束或當掉時一起結束
pub struct Proc {
    pub child: Child,
    #[cfg(windows)]
    _job: Option<crate::ytlist::Job>,
}

impl Proc {
    pub fn spawn(cmd: &mut Command) -> std::io::Result<Self> {
        crate::util::no_window_low(cmd);
        let child = cmd.spawn()?;
        Ok(Self {
            #[cfg(windows)]
            _job: crate::ytlist::Job::for_child(&child),
            child,
        })
    }

    pub fn kill(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

struct Running {
    proc: Proc,
    port: u16,
    key: String,
    tag: String,
}

pub struct Engine {
    name: &'static str,
    running: Mutex<Option<Running>>,
    /// 最後一次使用的時間(UNIX 毫秒)與進行中的請求數,給閒置關閉用
    last_used: AtomicU64,
    active: AtomicUsize,
    watchdog: Once,
}

/// 進行中的請求;離開作用域時結束
pub struct Busy(&'static Engine);

impl Drop for Busy {
    fn drop(&mut self) {
        self.0.last_used.store(now_ms(), Ordering::Relaxed);
        self.0.active.fetch_sub(1, Ordering::Relaxed);
    }
}

impl Engine {
    pub const fn new(name: &'static str) -> Self {
        Self { name, running: Mutex::new(None), last_used: AtomicU64::new(0), active: AtomicUsize::new(0), watchdog: Once::new() }
    }

    /// 確保引擎以 `tag`(模型或設定)在執行,回傳 (連接埠, 金鑰)。沒有在執行時用 `start` 啟動,準備好才返回
    pub fn ensure(&'static self, tag: &str, start: impl FnOnce(u16) -> Result<(Proc, String), String>) -> Result<(u16, String), String> {
        let mut g = self.running.lock().map_err(|_| t!("內部錯誤", "Internal error"))?;
        if let Some(r) = g.as_mut() {
            if r.tag == tag && matches!(r.proc.child.try_wait(), Ok(None)) {
                self.last_used.store(now_ms(), Ordering::Relaxed);
                return Ok((r.port, r.key.clone()));
            }
            r.proc.kill();
            *g = None;
        }
        let port = std::net::TcpListener::bind("127.0.0.1:0").and_then(|l| l.local_addr()).map(|a| a.port()).map_err(|e| e.to_string())?;
        let (proc, key) = start(port)?;
        self.last_used.store(now_ms(), Ordering::Relaxed);
        *g = Some(Running { proc, port, key: key.clone(), tag: tag.to_string() });
        self.watchdog.call_once(|| {
            let _ = std::thread::Builder::new().name(format!("{}-idle", self.name)).spawn(|| loop {
                std::thread::sleep(Duration::from_secs(20));
                let idle = now_ms().saturating_sub(self.last_used.load(Ordering::Relaxed));
                if !self.busy() && idle > IDLE_STOP.as_millis() as u64 && self.pid().is_some() {
                    dbg_t(&format!("{} idle, stopping", self.name));
                    self.stop();
                }
            });
        });
        Ok((port, key))
    }

    /// 送請求之前呼叫,傳回值留到請求結束:期間不會因閒置而關閉
    pub fn begin(&'static self) -> Busy {
        self.active.fetch_add(1, Ordering::Relaxed);
        Busy(self)
    }

    pub fn busy(&self) -> bool {
        self.active.load(Ordering::Relaxed) > 0
    }

    pub fn pid(&self) -> Option<u32> {
        self.running.lock().ok()?.as_ref().map(|r| r.proc.child.id())
    }

    /// 結束引擎(閒置、程式結束、刪除模型時)
    pub fn stop(&self) {
        if let Ok(mut g) = self.running.lock() {
            if let Some(mut r) = g.take() {
                r.proc.kill();
            }
        }
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn starts_reuses_switches_and_stops() {
        static E: Engine = Engine::new("test");
        // 用一定存在、會執行一陣子的系統程式代替引擎
        let start = |_port| Proc::spawn(Command::new(r"C:\Windows\System32\ping.exe").args(["-n", "30", "127.0.0.1"]).stdout(std::process::Stdio::null())).map(|p| (p, "k".to_string())).map_err(|e| e.to_string());
        let (port, key) = E.ensure("a", start).unwrap();
        let pid = E.pid().unwrap();
        assert_eq!(key, "k");
        // 同樣的設定沿用;不同的設定換一個
        assert_eq!(E.ensure("a", |_| Err("must not start".into())).unwrap().0, port);
        assert_eq!(E.pid(), Some(pid));
        E.ensure("b", start).unwrap();
        assert_ne!(E.pid(), Some(pid));
        // 啟動失敗:舊的已經停了,不會留下半套狀態
        assert_eq!(E.ensure("c", |_| Err("no".into())), Err("no".into()));
        assert_eq!(E.pid(), None);
        E.ensure("a", start).unwrap();
        {
            let _b = E.begin();
            assert!(E.busy());
        }
        assert!(!E.busy());
        E.stop();
        assert_eq!(E.pid(), None);
    }
}
