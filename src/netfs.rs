//! 判斷檔案是否在網路磁碟(SMB / NFS 等)上。

use std::path::Path;

#[cfg(windows)]
pub fn is_network(p: &Path) -> bool {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::GetDriveTypeW;
    const DRIVE_REMOTE: u32 = 4;
    let s = p.to_string_lossy();
    // \\server\share、\\?\UNC\server\share
    if s.get(..8).is_some_and(|p| p.eq_ignore_ascii_case(r"\\?\UNC\")) || (s.starts_with(r"\\") && !s.starts_with(r"\\?\") && !s.starts_with(r"\\.\")) {
        return true;
    }
    let body = s.strip_prefix(r"\\?\").unwrap_or(&s);
    let b = body.as_bytes();
    if b.len() >= 2 && b[1] == b':' && b[0].is_ascii_alphabetic() {
        let root: Vec<u16> = std::ffi::OsStr::new(&format!("{}:\\", b[0] as char))
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        return unsafe { GetDriveTypeW(root.as_ptr()) } == DRIVE_REMOTE;
    }
    false
}

#[cfg(not(windows))]
pub fn is_network(p: &Path) -> bool {
    // 測試用:把某個路徑前綴當作網路磁碟
    if let Ok(prefix) = std::env::var("SP_DEBUG_NET_PREFIX") {
        if p.to_string_lossy().starts_with(&prefix) {
            return true;
        }
    }
    let Ok(mounts) = std::fs::read_to_string("/proc/mounts") else { return false };
    let ps = p.to_string_lossy();
    let mut best: Option<(usize, bool)> = None;
    for line in mounts.lines() {
        let mut it = line.split_whitespace();
        let (_, Some(mnt), Some(fs)) = (it.next(), it.next(), it.next()) else { continue };
        let boundary = mnt == "/" || ps.len() == mnt.len() || ps.as_bytes().get(mnt.len()) == Some(&b'/');
        if ps.starts_with(mnt) && boundary && best.map(|(l, _)| mnt.len() > l).unwrap_or(true) {
            let net = matches!(fs, "cifs" | "smb3" | "smbfs" | "nfs" | "nfs4" | "fuse.sshfs" | "9p");
            best = Some((mnt.len(), net));
        }
    }
    best.map(|(_, n)| n).unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn unc_and_local_paths() {
        for unc in [r"\\nas\videos\movie.mkv", r"\\?\UNC\nas\videos\movie.mkv", r"\\?\unc\server\share\a.mkv"] {
            let p = Path::new(unc);
            assert!(is_network(p), "{unc}");
            // 網路磁碟走 netfs 設定,不套用 http(s) 串流邏輯
            assert!(!crate::features::is_url_path(p), "{unc}");
        }
        for local in [r"C:\videos\movie.mkv", r"\\?\C:\videos\movie.mkv", r"\\.\NUL"] {
            assert!(!is_network(Path::new(local)), "{local}");
        }
    }
}
