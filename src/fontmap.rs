//! 唯讀的記憶體映射檔案(給 egui 當字型資料用)。
//!
//! 微軟正黑體 `msjh.ttc` 約 20MB。整檔讀進 `Vec` 會佔用 20MB 私有記憶體;
//! 改用記憶體映射後,只有實際用到的字形所在頁面才會載入,
//! 而且這些頁面由檔案支撐,和其他開著同一字型的程式共用,不算私有記憶體。

use std::path::Path;

#[cfg(windows)]
mod imp {
    use super::*;
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::{CloseHandle, GENERIC_READ, HANDLE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, GetFileSizeEx, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_READ, OPEN_EXISTING,
    };
    use windows_sys::Win32::System::Memory::{
        CreateFileMappingW, MapViewOfFile, UnmapViewOfFile, FILE_MAP_READ, MEMORY_MAPPED_VIEW_ADDRESS, PAGE_READONLY,
    };

    /// 字型檔不該超過這個大小(目前最大的系統 CJK 字型約 30MB)
    const MAX_LEN: i64 = 256 * 1024 * 1024;

    pub struct MappedFile {
        view: MEMORY_MAPPED_VIEW_ADDRESS,
        len: usize,
        mapping: HANDLE,
        file: HANDLE,
    }

    // 映射是唯讀的,建立後內容不變,可以在執行緒間共用
    unsafe impl Send for MappedFile {}
    unsafe impl Sync for MappedFile {}

    impl MappedFile {
        pub fn open(path: &Path) -> Option<Self> {
            let wide: Vec<u16> = path.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
            unsafe {
                // 只允許其他程式「讀」,檔案在映射期間不會被改寫或截斷
                let file = CreateFileW(
                    wide.as_ptr(),
                    GENERIC_READ,
                    FILE_SHARE_READ,
                    std::ptr::null(),
                    OPEN_EXISTING,
                    FILE_ATTRIBUTE_NORMAL,
                    std::ptr::null_mut(),
                );
                if file == INVALID_HANDLE_VALUE {
                    return None;
                }
                let mut size: i64 = 0;
                if GetFileSizeEx(file, &mut size) == 0 || size <= 0 || size > MAX_LEN {
                    CloseHandle(file);
                    return None;
                }
                let mapping = CreateFileMappingW(file, std::ptr::null(), PAGE_READONLY, 0, 0, std::ptr::null());
                if mapping.is_null() {
                    CloseHandle(file);
                    return None;
                }
                let view = MapViewOfFile(mapping, FILE_MAP_READ, 0, 0, 0);
                if view.Value.is_null() {
                    CloseHandle(mapping);
                    CloseHandle(file);
                    return None;
                }
                Some(Self { view, len: size as usize, mapping, file })
            }
        }
    }

    impl AsRef<[u8]> for MappedFile {
        fn as_ref(&self) -> &[u8] {
            unsafe { std::slice::from_raw_parts(self.view.Value as *const u8, self.len) }
        }
    }

    impl Drop for MappedFile {
        fn drop(&mut self) {
            unsafe {
                UnmapViewOfFile(self.view);
                CloseHandle(self.mapping);
                CloseHandle(self.file);
            }
        }
    }
}

/// 其他平台:直接讀進記憶體(行為和以前一樣)
#[cfg(not(windows))]
mod imp {
    use super::*;
    pub struct MappedFile(Vec<u8>);
    impl MappedFile {
        pub fn open(path: &Path) -> Option<Self> {
            std::fs::read(path).ok().map(Self)
        }
    }
    impl AsRef<[u8]> for MappedFile {
        fn as_ref(&self) -> &[u8] {
            &self.0
        }
    }
}

pub use imp::MappedFile;
