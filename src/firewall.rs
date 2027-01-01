//! Windows 防火牆:檢查手機遙控 / 一起看的連線會不會被擋,並在使用者同意(UAC)後加入允許規則。
//!
//! 第一次開啟連接埠時 Windows 的詢問通常只會建立「私人網路」的規則;但手機熱點在 Windows 預設是
//! 「公用」網路,電腦自己開的行動熱點也沒有網路設定檔(以公用處理),所以兩種熱點都會被擋。
//! 加入的規則只限這個執行檔、TCP、同一個子網路(LocalSubnet)的裝置。

/// 以系統管理員身分重新執行自己時的參數(預設只開放私人 / 網域網路;加 `-public` 才含公用網路)
pub const ARG: &str = "--allow-firewall";
pub const ARG_PUBLIC: &str = "--allow-firewall-public";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// 可以連入(或防火牆已關閉)
    Allowed,
    /// 沒有允許這種網路的規則,或有封鎖規則
    Blocked,
    /// 防火牆設定為封鎖所有連入(加規則也沒有用)
    BlockAll,
}

/// 一條和這個執行檔有關的連入規則
#[derive(Debug, Clone, Copy)]
struct Rule {
    allow: bool,
    profiles: i32,
}

/// 封鎖規則優先於允許規則
fn evaluate(rules: &[Rule], profile: i32) -> State {
    let hit = |allow: bool| rules.iter().any(|r| r.allow == allow && r.profiles & profile != 0);
    if hit(true) && !hit(false) {
        State::Allowed
    } else {
        State::Blocked
    }
}

#[cfg(windows)]
pub use imp::{allow_elevated, apply, check};

#[cfg(windows)]
mod imp {
    use super::*;
    use windows::core::{Interface, BSTR, GUID};
    use windows::Win32::Foundation::{VARIANT_FALSE, VARIANT_TRUE};
    use windows::Win32::NetworkManagement::WindowsFirewall::*;
    use windows::Win32::Networking::NetworkListManager::*;
    use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CoUninitialize, IDispatch, CLSCTX_ALL, COINIT_MULTITHREADED};
    use windows::Win32::System::Ole::IEnumVARIANT;
    use windows::Win32::System::Variant::VARIANT;

    const RULE_NAME: &str = "SimplePlayer (LAN)";

    /// 在自己的執行緒執行,不影響 UI 執行緒的 COM 模式
    fn with_com<T: Send + 'static>(f: impl FnOnce() -> windows::core::Result<T> + Send + 'static) -> Result<T, String> {
        std::thread::spawn(move || unsafe {
            CoInitializeEx(None, COINIT_MULTITHREADED).ok().map_err(|e| e.to_string())?;
            let r = f().map_err(|e| e.to_string());
            CoUninitialize();
            r
        })
        .join()
        .map_err(|_| "thread panicked".to_string())?
    }

    fn exe_path() -> String {
        let p = std::env::current_exe().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
        p.strip_prefix(r"\\?\").map(str::to_string).unwrap_or(p)
    }

    /// 這個執行檔的 TCP 連入規則(含停用的)
    unsafe fn own_rules(all: &INetFwRules, exe: &str) -> windows::core::Result<Vec<INetFwRule>> {
        let exe = exe.to_lowercase();
        let en: IEnumVARIANT = all._NewEnum()?.cast()?;
        let mut out = Vec::new();
        loop {
            let mut v = [VARIANT::default()];
            let mut n = 0u32;
            if en.Next(&mut v, &mut n).is_err() || n == 0 {
                break;
            }
            let Ok(r) = IDispatch::try_from(&v[0]).and_then(|d| d.cast::<INetFwRule>()) else { continue };
            let app = r.ApplicationName().map(|s| s.to_string().to_lowercase()).unwrap_or_default();
            if app != exe || r.Direction()? != NET_FW_RULE_DIR_IN {
                continue;
            }
            if matches!(r.Protocol()?, p if p == NET_FW_IP_PROTOCOL_TCP.0 || p == NET_FW_IP_PROTOCOL_ANY.0) {
                out.push(r);
            }
        }
        Ok(out)
    }

    /// 這張網卡目前套用的防火牆設定檔;沒有網路設定檔的介面(電腦自己開的行動熱點)以「公用」處理
    unsafe fn profile_of(adapter: &str) -> NET_FW_PROFILE_TYPE2 {
        let find = || -> windows::core::Result<NET_FW_PROFILE_TYPE2> {
            let want = adapter.trim_matches(['{', '}']).to_string();
            let nlm: INetworkListManager = CoCreateInstance(&NetworkListManager, None, CLSCTX_ALL)?;
            let en = nlm.GetNetworkConnections()?;
            loop {
                let mut c: [Option<INetworkConnection>; 1] = [None];
                let mut n = 0u32;
                en.Next(&mut c, Some(&mut n))?;
                let Some(c) = c[0].take().filter(|_| n > 0) else { return Ok(NET_FW_PROFILE2_PUBLIC) };
                let id: GUID = c.GetAdapterId()?;
                if format!("{id:?}").eq_ignore_ascii_case(&want) {
                    return Ok(match c.GetNetwork()?.GetCategory()? {
                        NLM_NETWORK_CATEGORY_PRIVATE => NET_FW_PROFILE2_PRIVATE,
                        NLM_NETWORK_CATEGORY_DOMAIN_AUTHENTICATED => NET_FW_PROFILE2_DOMAIN,
                        _ => NET_FW_PROFILE2_PUBLIC,
                    });
                }
            }
        };
        find().unwrap_or(NET_FW_PROFILE2_PUBLIC)
    }

    /// 從這張網卡(GetAdaptersAddresses 的 AdapterName)連進來會不會被 Windows 防火牆擋下。
    /// 要列舉所有規則,請在背景執行緒呼叫。
    pub fn check(adapter: &str) -> Result<State, String> {
        let adapter = adapter.to_string();
        with_com(move || unsafe {
            let fw: INetFwPolicy2 = CoCreateInstance(&NetFwPolicy2, None, CLSCTX_ALL)?;
            let prof = profile_of(&adapter);
            if fw.get_FirewallEnabled(prof)? == VARIANT_FALSE {
                return Ok(State::Allowed);
            }
            if fw.get_BlockAllInboundTraffic(prof)? != VARIANT_FALSE {
                return Ok(State::BlockAll);
            }
            let mut rules = Vec::new();
            for r in own_rules(&fw.Rules()?, &exe_path())? {
                if r.Enabled()? == VARIANT_FALSE {
                    continue;
                }
                let allow = r.Action()? == NET_FW_ACTION_ALLOW;
                // 只開放特定連接埠的允許規則不算(連接埠可能會換)
                let ports = r.LocalPorts().map(|s| s.to_string()).unwrap_or_default();
                if allow && !matches!(ports.as_str(), "" | "*") {
                    continue;
                }
                rules.push(Rule { allow, profiles: r.Profiles()? });
            }
            Ok(evaluate(&rules, prof.0))
        })
    }

    /// 加入允許規則(需要系統管理員權限)。預設只開放私人 / 網域網路;使用者明確勾選才含公用網路,
    /// 且不靜默停用既有的封鎖規則。
    pub fn apply(include_public: bool) -> Result<(), String> {
        let profiles = if include_public {
            NET_FW_PROFILE2_ALL.0
        } else {
            NET_FW_PROFILE2_PRIVATE.0 | NET_FW_PROFILE2_DOMAIN.0
        };
        with_com(move || unsafe {
            let fw: INetFwPolicy2 = CoCreateInstance(&NetFwPolicy2, None, CLSCTX_ALL)?;
            let all = fw.Rules()?;
            let exe = exe_path();
            let mut mine = None;
            for r in own_rules(&all, &exe)? {
                if r.Action()? == NET_FW_ACTION_ALLOW && r.Name()? == RULE_NAME {
                    mine = Some(r);
                    break;
                }
            }
            if let Some(r) = mine {
                r.SetProfiles(profiles)?;
                r.SetRemoteAddresses(&BSTR::from("LocalSubnet"))?;
                return r.SetEnabled(VARIANT_TRUE);
            }
            let r: INetFwRule = CoCreateInstance(&NetFwRule, None, CLSCTX_ALL)?;
            r.SetName(&BSTR::from(RULE_NAME))?;
            r.SetDescription(&BSTR::from("Phone remote and Watch together: devices on the same subnet only"))?;
            r.SetApplicationName(&BSTR::from(exe.as_str()))?;
            r.SetProtocol(NET_FW_IP_PROTOCOL_TCP.0)?;
            r.SetDirection(NET_FW_RULE_DIR_IN)?;
            r.SetRemoteAddresses(&BSTR::from("LocalSubnet"))?;
            r.SetProfiles(profiles)?;
            r.SetAction(NET_FW_ACTION_ALLOW)?;
            r.SetEnabled(VARIANT_TRUE)?;
            all.Add(&r)
        })
    }

    /// 用 UAC 提升權限執行 `SimplePlayer.exe --allow-firewall[-public]`,等它結束。使用者取消時回傳 false。
    pub fn allow_elevated(include_public: bool) -> bool {
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::Threading::{GetExitCodeProcess, WaitForSingleObject, INFINITE};
        use windows_sys::Win32::UI::Shell::{ShellExecuteExW, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW};
        use crate::util::wide as w;
        let (verb, file, args) = (w("runas"), w(exe_path()), w(if include_public { ARG_PUBLIC } else { ARG }));
        unsafe {
            let mut i: SHELLEXECUTEINFOW = std::mem::zeroed();
            i.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
            i.fMask = SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC;
            i.lpVerb = verb.as_ptr();
            i.lpFile = file.as_ptr();
            i.lpParameters = args.as_ptr();
            if ShellExecuteExW(&mut i) == 0 || i.hProcess.is_null() {
                return false;
            }
            WaitForSingleObject(i.hProcess, INFINITE);
            let mut code = 1u32;
            GetExitCodeProcess(i.hProcess, &mut code);
            CloseHandle(i.hProcess);
            code == 0
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PRIVATE: i32 = 2;
    const PUBLIC: i32 = 4;

    #[test]
    fn rules() {
        let allow = |profiles| Rule { allow: true, profiles };
        let block = |profiles| Rule { allow: false, profiles };
        assert_eq!(evaluate(&[], PRIVATE), State::Blocked);
        // Windows 的詢問只勾「私人網路」:熱點(公用)被擋
        assert_eq!(evaluate(&[allow(PRIVATE)], PRIVATE), State::Allowed);
        assert_eq!(evaluate(&[allow(PRIVATE)], PUBLIC), State::Blocked);
        assert_eq!(evaluate(&[allow(PRIVATE), allow(i32::MAX)], PUBLIC), State::Allowed);
        // 封鎖規則優先
        assert_eq!(evaluate(&[allow(i32::MAX), block(PUBLIC)], PUBLIC), State::Blocked);
        assert_eq!(evaluate(&[allow(i32::MAX), block(PUBLIC)], PRIVATE), State::Allowed);
    }

    /// 真的查詢這台電腦的防火牆(只讀取)
    #[cfg(windows)]
    #[test]
    fn check_runs() {
        let t = std::time::Instant::now();
        for a in crate::net::lan_addrs() {
            let s = check(&a.adapter);
            println!("{a:?} -> {s:?}");
            assert!(s.is_ok(), "{s:?}");
        }
        println!("{:?}", t.elapsed());
    }
}
