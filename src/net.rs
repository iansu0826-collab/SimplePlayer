//! 區域網路功能(手機遙控、一起看)共用的小工具:亂數、本機 IP、只接受區域網路的連線、QR code。

use std::net::{IpAddr, Ipv4Addr, SocketAddr};

/// 作業系統的密碼學亂數。存取碼與金鑰都靠它:失敗時寧可結束程式,也不能用猜得到的固定值
pub fn random_bytes<const N: usize>() -> [u8; N] {
    let mut b = [0u8; N];
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::Security::Cryptography::{BCryptGenRandom, BCRYPT_USE_SYSTEM_PREFERRED_RNG};
        let r = BCryptGenRandom(std::ptr::null_mut(), b.as_mut_ptr(), N as u32, BCRYPT_USE_SYSTEM_PREFERRED_RNG);
        assert!(r == 0, "BCryptGenRandom failed: {r:#x}");
    }
    #[cfg(not(windows))]
    {
        use std::io::Read;
        std::fs::File::open("/dev/urandom").and_then(|mut f| f.read_exact(&mut b)).expect("/dev/urandom");
    }
    b
}

/// 網址可直接使用的隨機字串(a-z0-9,約 5.2 bit / 字)
pub fn random_token(len: usize) -> String {
    const CH: &[u8] = b"abcdefghijkmnpqrstuvwxyz23456789";
    let mut out = String::with_capacity(len);
    while out.len() < len {
        for b in random_bytes::<32>() {
            if out.len() < len {
                out.push(CH[(b & 31) as usize] as char);
            }
        }
    }
    out
}

/// 6 位數字的房間代碼
pub fn random_code() -> String {
    let b = random_bytes::<8>();
    format!("{:06}", u64::from_le_bytes(b) % 1_000_000)
}

/// 網路介面的種類,依「手機最可能連得到」的順序
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum NetKind {
    /// 這台電腦自己開的行動熱點(網際網路共用)
    Hotspot,
    /// 一般的區域網路(Wi-Fi、有線、手機分享的熱點)
    Lan,
    /// 沒有閘道的介面(直接對接、虛擬機的虛擬網卡)
    Isolated,
    /// Tailscale、VPN 等虛擬網路
    Vpn,
    /// 公開位址(手機在同一個網路也不一定連得到)
    Public,
}

/// 這台電腦的一個 IPv4 位址
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LanAddr {
    pub ip: Ipv4Addr,
    pub kind: NetKind,
    /// 連線名稱(例如「Wi-Fi」)
    pub name: String,
    /// 網卡的 GUID(`{…}`)
    pub adapter: String,
    metric: u32,
}

fn is_cgnat(ip: Ipv4Addr) -> bool {
    let o = ip.octets();
    o[0] == 100 && (o[1] & 0xc0) == 64
}

/// `tunnel`:介面類型是 PPP / 通道 / 虛擬;`wifi_direct`:Windows 行動熱點用的虛擬網卡
fn classify(ip: Ipv4Addr, has_gateway: bool, tunnel: bool, wifi_direct: bool) -> Option<NetKind> {
    if ip.is_loopback() || ip.is_unspecified() || ip.is_link_local() {
        return None;
    }
    Some(if tunnel || is_cgnat(ip) {
        NetKind::Vpn
    } else if !ip.is_private() {
        NetKind::Public
    } else if has_gateway {
        NetKind::Lan
    } else if wifi_direct || ip.octets()[..3] == [192, 168, 137] {
        // 192.168.137.0/24 是 Windows 網際網路共用的固定網段
        NetKind::Hotspot
    } else {
        NetKind::Isolated
    })
}

/// 這台電腦所有可能讓手機連入的 IPv4 位址,最可能的排在最前面。
///
/// 不能只看預設路由:電腦開行動熱點時,預設路由是上網的那張網卡,手機卻在熱點的網段。
#[cfg(windows)]
pub fn lan_addrs() -> Vec<LanAddr> {
    use windows_sys::Win32::NetworkManagement::IpHelper::*;
    use windows_sys::Win32::NetworkManagement::Ndis::IfOperStatusUp;
    use windows_sys::Win32::Networking::WinSock::{IpDadStatePreferred, AF_INET, SOCKADDR_IN};
    let mut size = 16 * 1024u32;
    let mut buf: Vec<u64> = Vec::new();
    let mut ok = false;
    for _ in 0..4 {
        buf.resize(size as usize / 8 + 1, 0); // u64:緩衝區要對齊
        let flags = GAA_FLAG_INCLUDE_GATEWAYS | GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER;
        match unsafe { GetAdaptersAddresses(AF_INET as u32, flags, std::ptr::null(), buf.as_mut_ptr().cast(), &mut size) } {
            0 => {
                ok = true;
                break;
            }
            111 => {} // ERROR_BUFFER_OVERFLOW:size 已更新
            _ => break,
        }
    }
    let mut out = Vec::new();
    if !ok {
        return out;
    }
    unsafe fn wide(p: *const u16) -> String {
        if p.is_null() {
            return String::new();
        }
        let n = (0..).take_while(|&i| *p.add(i) != 0).count();
        String::from_utf16_lossy(std::slice::from_raw_parts(p, n))
    }
    unsafe {
        let mut a = buf.as_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>();
        while let Some(ad) = a.as_ref() {
            a = ad.Next;
            if ad.OperStatus != IfOperStatusUp {
                continue;
            }
            let tunnel = matches!(ad.IfType, IF_TYPE_PPP | IF_TYPE_TUNNEL | IF_TYPE_PROP_VIRTUAL);
            let wifi_direct = wide(ad.Description).contains("Wi-Fi Direct Virtual Adapter");
            let mut u = ad.FirstUnicastAddress;
            while let Some(un) = u.as_ref() {
                u = un.Next;
                let sa = un.Address.lpSockaddr;
                if sa.is_null() || (*sa).sa_family != AF_INET || un.DadState != IpDadStatePreferred {
                    continue;
                }
                let ip = Ipv4Addr::from(u32::from_be((*sa.cast::<SOCKADDR_IN>()).sin_addr.S_un.S_addr));
                if let Some(kind) = classify(ip, !ad.FirstGatewayAddress.is_null(), tunnel, wifi_direct) {
                    let adapter = std::ffi::CStr::from_ptr(ad.AdapterName.cast()).to_string_lossy().into_owned();
                    out.push(LanAddr { ip, kind, name: wide(ad.FriendlyName), adapter, metric: ad.Ipv4Metric });
                }
            }
        }
    }
    out.sort_by_key(|a| (a.kind, a.metric));
    out
}

#[cfg(not(windows))]
pub fn lan_addrs() -> Vec<LanAddr> {
    // UDP connect 不會真的送出封包,只用來找出對外連線的那張網卡
    let find = || {
        let s = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
        for target in ["192.168.0.1:9", "10.0.0.1:9", "8.8.8.8:9"] {
            if s.connect(target).is_ok() {
                if let Ok(SocketAddr::V4(a)) = s.local_addr() {
                    if let Some(kind) = classify(*a.ip(), true, false, false) {
                        return Some(LanAddr { ip: *a.ip(), kind, name: String::new(), adapter: String::new(), metric: 0 });
                    }
                }
            }
        }
        None
    };
    find().into_iter().collect()
}

/// 只接受區域網路(私有位址、本機、link-local)與 Tailscale 等 CGNAT 位址(100.64.0.0/10)的連線
pub fn is_lan_peer(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v) => {
            v.is_private() || v.is_loopback() || v.is_link_local() || is_cgnat(v)
        }
        IpAddr::V6(v) => {
            if let Some(v4) = v.to_ipv4_mapped() {
                return is_lan_peer(IpAddr::V4(v4));
            }
            let s = v.segments();
            v.is_loopback() || (s[0] & 0xfe00) == 0xfc00 || (s[0] & 0xffc0) == 0xfe80
        }
    }
}

/// 位址是否只是「主機:連接埠」或「主機」;連接埠沒寫時用 default_port
pub fn parse_host_port(s: &str, default_port: u16) -> Option<(String, u16)> {
    let s = s.trim().trim_start_matches("http://").trim_end_matches('/');
    if s.is_empty() || s.len() > 255 || s.chars().any(|c| c.is_whitespace() || c == '/' || c == '@') {
        return None;
    }
    if let Ok(sa) = s.parse::<SocketAddr>() {
        return Some((sa.ip().to_string(), sa.port()));
    }
    match s.rsplit_once(':') {
        Some((h, p)) if !h.contains(':') => Some((h.to_string(), p.parse().ok().filter(|p| *p > 0)?)),
        _ => Some((s.trim_matches(['[', ']']).to_string(), default_port)),
    }
}

/// 文字 → QR code 的點陣(true = 黑);失敗回傳 None
pub fn qr_matrix(text: &str) -> Option<Vec<Vec<bool>>> {
    let qr = qrcodegen::QrCode::encode_text(text, qrcodegen::QrCodeEcc::Medium).ok()?;
    let n = qr.size();
    Some((0..n).map(|y| (0..n).map(|x| qr.get_module(x, y)).collect()).collect())
}

/// 用 egui 畫 QR code(白底、四周留白 4 格)
pub fn draw_qr(ui: &mut eframe::egui::Ui, m: &[Vec<bool>], size: f32) {
    use eframe::egui::{Color32, Rect, Sense, Vec2};
    let n = m.len() as f32 + 8.0;
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
    let p = ui.painter();
    p.rect_filled(rect, 4.0, Color32::WHITE);
    let cell = size / n;
    for (y, row) in m.iter().enumerate() {
        for (x, &on) in row.iter().enumerate() {
            if on {
                let min = rect.min + Vec2::new((x as f32 + 4.0) * cell, (y as f32 + 4.0) * cell);
                p.rect_filled(Rect::from_min_size(min, Vec2::splat(cell + 0.3)), 0.0, Color32::BLACK);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lan_peers() {
        for ok in ["192.168.1.5", "10.0.0.2", "172.16.4.4", "127.0.0.1", "169.254.1.1", "100.100.1.1", "::1", "fe80::1", "fd00::5", "::ffff:192.168.1.2"] {
            assert!(is_lan_peer(ok.parse().unwrap()), "{ok}");
        }
        for bad in ["8.8.8.8", "1.1.1.1", "100.128.0.1", "172.32.0.1", "2001:4860::8888", "::ffff:8.8.8.8"] {
            assert!(!is_lan_peer(bad.parse().unwrap()), "{bad}");
        }
    }

    #[test]
    fn address_kinds() {
        let c = |ip: &str, gw, tun, wd| classify(ip.parse().unwrap(), gw, tun, wd);
        // 電腦開行動熱點:手機在 192.168.137.x,要排在上網的網卡前面
        assert_eq!(c("192.168.137.1", false, false, true), Some(NetKind::Hotspot));
        assert_eq!(c("192.168.137.1", false, false, false), Some(NetKind::Hotspot));
        assert!(NetKind::Hotspot < NetKind::Lan && NetKind::Lan < NetKind::Vpn && NetKind::Vpn < NetKind::Public);
        // 電腦連到別台 Windows 開的熱點:有閘道,是一般區域網路
        assert_eq!(c("192.168.137.20", true, false, false), Some(NetKind::Lan));
        // 連到 iPhone / Android 的熱點
        assert_eq!(c("172.20.10.2", true, false, false), Some(NetKind::Lan));
        assert_eq!(c("192.168.43.20", true, false, false), Some(NetKind::Lan));
        assert_eq!(c("172.25.0.1", false, false, false), Some(NetKind::Isolated));
        assert_eq!(c("100.126.1.2", false, true, false), Some(NetKind::Vpn));
        assert_eq!(c("10.8.0.2", true, true, false), Some(NetKind::Vpn));
        assert_eq!(c("203.0.113.2", true, false, false), Some(NetKind::Public));
        assert_eq!(c("169.254.3.4", false, false, true), None);
        assert_eq!(c("127.0.0.1", false, false, false), None);
    }

    #[test]
    fn host_port() {
        assert_eq!(parse_host_port("192.168.1.5:9000", 1), Some(("192.168.1.5".into(), 9000)));
        assert_eq!(parse_host_port(" 192.168.1.5 ", 8781), Some(("192.168.1.5".into(), 8781)));
        assert_eq!(parse_host_port("my-pc", 8781), Some(("my-pc".into(), 8781)));
        assert_eq!(parse_host_port("[fe80::1]:99", 1), Some(("fe80::1".into(), 99)));
        assert_eq!(parse_host_port("pc:0", 1), None);
        assert_eq!(parse_host_port("a b", 1), None);
        assert_eq!(parse_host_port("", 1), None);
    }

    #[test]
    fn tokens_and_codes() {
        let t = random_token(24);
        assert_eq!(t.len(), 24);
        assert!(t.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit()));
        assert_ne!(random_token(24), t);
        let c = random_code();
        assert!(c.len() == 6 && c.bytes().all(|b| b.is_ascii_digit()));
        let m = qr_matrix("http://192.168.1.5:8780/r/abcdefghijkmnpqrstuvw").unwrap();
        assert!(m.len() >= 21 && m.iter().all(|r| r.len() == m.len()));
    }
}
