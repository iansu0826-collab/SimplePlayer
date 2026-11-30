//! 區域網路功能(手機遙控、一起看)共用的小工具:亂數、本機 IP、只接受區域網路的連線、QR code。

use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};

/// 作業系統的密碼學亂數
pub fn random_bytes<const N: usize>() -> [u8; N] {
    let mut b = [0u8; N];
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::Security::Cryptography::{BCryptGenRandom, BCRYPT_USE_SYSTEM_PREFERRED_RNG};
        BCryptGenRandom(std::ptr::null_mut(), b.as_mut_ptr(), N as u32, BCRYPT_USE_SYSTEM_PREFERRED_RNG);
    }
    #[cfg(not(windows))]
    {
        use std::io::Read;
        if let Ok(mut f) = std::fs::File::open("/dev/urandom") {
            let _ = f.read_exact(&mut b);
        }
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

/// 這台電腦在區域網路上的 IPv4 位址(對外連線會用的那張網卡;UDP connect 不會真的送出封包)
pub fn local_ipv4() -> Option<Ipv4Addr> {
    let s = UdpSocket::bind("0.0.0.0:0").ok()?;
    for target in ["192.168.0.1:9", "10.0.0.1:9", "8.8.8.8:9"] {
        if s.connect(target).is_ok() {
            if let Ok(SocketAddr::V4(a)) = s.local_addr() {
                if !a.ip().is_unspecified() && !a.ip().is_loopback() {
                    return Some(*a.ip());
                }
            }
        }
    }
    None
}

/// 只接受區域網路(私有位址、本機、link-local)與 Tailscale 等 CGNAT 位址(100.64.0.0/10)的連線
pub fn is_lan_peer(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v) => {
            let o = v.octets();
            v.is_private() || v.is_loopback() || v.is_link_local() || (o[0] == 100 && (o[1] & 0xc0) == 64)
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
