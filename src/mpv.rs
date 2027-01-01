//! libmpv 的最小 FFI 封裝。
//!
//! 不在編譯期連結 libmpv,而是執行期用 libloading 載入 `libmpv-2.dll`(Windows)
//! 或 `libmpv.so.2`(Linux),所以編譯時不需要 import library,也不需要 mpv 標頭檔。

use libloading::Library;
use std::ffi::{c_char, c_double, c_int, c_void, CStr, CString};
use std::path::PathBuf;
use std::sync::Arc;

pub type Handle = *mut c_void;
pub type RenderCtx = *mut c_void;

// ---- mpv_format -----------------------------------------------------------
pub const FMT_STRING: c_int = 1;
pub const FMT_FLAG: c_int = 3;
pub const FMT_INT64: c_int = 4;
pub const FMT_DOUBLE: c_int = 5;
pub const FMT_NODE: c_int = 6;
pub const FMT_NODE_ARRAY: c_int = 7;
pub const FMT_NODE_MAP: c_int = 8;
pub const FMT_BYTE_ARRAY: c_int = 9;

// ---- mpv_event_id ---------------------------------------------------------
pub const EV_NONE: c_int = 0;
pub const EV_SHUTDOWN: c_int = 1;
pub const EV_LOG_MESSAGE: c_int = 2;
pub const EV_GET_PROPERTY_REPLY: c_int = 3;
pub const EV_START_FILE: c_int = 6;
pub const EV_END_FILE: c_int = 7;
pub const EV_FILE_LOADED: c_int = 8;
pub const EV_PLAYBACK_RESTART: c_int = 21;
pub const EV_PROPERTY_CHANGE: c_int = 22;

// ---- mpv_render_param_type ------------------------------------------------
const RP_API_TYPE: c_int = 1;
const RP_OPENGL_INIT_PARAMS: c_int = 2;
const RP_OPENGL_FBO: c_int = 3;
const RP_FLIP_Y: c_int = 4;
const RP_BLOCK_FOR_TARGET_TIME: c_int = 12;
const RP_SKIP_RENDERING: c_int = 13;

pub const RENDER_UPDATE_FRAME: u64 = 1;

#[allow(dead_code)]
pub const END_REASON_EOF: c_int = 0;
pub const END_REASON_ERROR: c_int = 4;

#[repr(C)]
#[derive(Copy, Clone)]
pub struct Event {
    pub event_id: c_int,
    pub error: c_int,
    pub reply_userdata: u64,
    pub data: *mut c_void,
}

#[repr(C)]
pub struct EventProperty {
    pub name: *const c_char,
    pub format: c_int,
    pub data: *mut c_void,
}

#[repr(C)]
pub struct EventLogMessage {
    pub prefix: *const c_char,
    pub level: *const c_char,
    pub text: *const c_char,
    pub log_level: c_int,
}

#[repr(C)]
pub struct EventStartFile {
    pub playlist_entry_id: i64,
}

#[repr(C)]
pub struct EventEndFile {
    pub reason: c_int,
    pub error: c_int,
    pub playlist_entry_id: i64,
}

#[repr(C)]
#[derive(Copy, Clone)]
union NodeU {
    string: *mut c_char,
    flag: c_int,
    int64: i64,
    double_: f64,
    list: *mut NodeList,
    ba: *mut ByteArray,
}

#[repr(C)]
pub(crate) struct Node {
    u: NodeU,
    format: c_int,
}

#[repr(C)]
struct NodeList {
    num: c_int,
    values: *mut Node,
    keys: *mut *mut c_char,
}

#[repr(C)]
struct ByteArray {
    data: *mut c_void,
    size: usize,
}

/// mpv_node 轉成的 Rust 值(只保留本程式用得到的型別)。
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    None,
    Str(String),
    Flag(bool),
    I64(i64),
    F64(f64),
    Array(Vec<Value>),
    Map(Vec<(String, Value)>),
}

impl Value {
    pub fn get(&self, key: &str) -> Option<&Value> {
        match self {
            Value::Map(m) => m.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::Str(s) => Some(s),
            _ => None,
        }
    }
    pub fn as_i64(&self) -> Option<i64> {
        match self {
            Value::I64(v) => Some(*v),
            Value::F64(v) if v.is_finite() => Some(*v as i64),
            _ => None,
        }
    }
    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Value::F64(v) => Some(*v),
            Value::I64(v) => Some(*v as f64),
            _ => None,
        }
    }
    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Value::Flag(b) => Some(*b),
            _ => None,
        }
    }
    pub fn as_array(&self) -> &[Value] {
        match self {
            Value::Array(a) => a,
            _ => &[],
        }
    }
}

/// 來自影片檔的清單(音軌、章節)可能很大或很深:限制元素數與巢狀層數
const NODE_MAX_ITEMS: c_int = 4096;
const NODE_MAX_DEPTH: u32 = 4;
const NODE_MAX_STR: usize = 4096;
const NODE_MAX_SUB_STR: usize = 8 * 1024 * 1024;

unsafe fn c_string(p: *const c_char) -> String {
    if p.is_null() {
        return String::new();
    }
    let s = CStr::from_ptr(p).to_string_lossy();
    // 例外:字幕內容直接放在網址裡的字幕軌(Bilibili 的 CC / AI 字幕:edl://…;%長度%data://text/plain,<整份 SRT>)。
    // 截斷會只剩前幾分鐘的字幕(影片後段的轉換 / 翻譯字幕就沒有內容);上限 8 MB
    let max = if (s.starts_with("edl://") || s.starts_with("data:")) && s.contains("data:") { NODE_MAX_SUB_STR } else { NODE_MAX_STR };
    if s.len() > max {
        let mut end = max;
        while !s.is_char_boundary(end) {
            end -= 1;
        }
        s[..end].to_string()
    } else {
        s.into_owned()
    }
}

unsafe fn node_value(n: &Node, depth: u32) -> Value {
    match n.format {
        FMT_STRING => Value::Str(c_string(n.u.string)),
        FMT_FLAG => Value::Flag(n.u.flag != 0),
        FMT_INT64 => Value::I64(n.u.int64),
        FMT_DOUBLE => Value::F64(n.u.double_),
        FMT_NODE_ARRAY | FMT_NODE_MAP if depth < NODE_MAX_DEPTH && !n.u.list.is_null() => {
            let l = &*n.u.list;
            let cnt = l.num.clamp(0, NODE_MAX_ITEMS) as usize;
            if cnt > 0 && l.values.is_null() {
                return Value::None;
            }
            if n.format == FMT_NODE_ARRAY {
                Value::Array((0..cnt).map(|i| node_value(&*l.values.add(i), depth + 1)).collect())
            } else {
                if cnt > 0 && l.keys.is_null() {
                    return Value::None;
                }
                Value::Map((0..cnt).map(|i| (c_string(*l.keys.add(i)), node_value(&*l.values.add(i), depth + 1))).collect())
            }
        }
        _ => Value::None,
    }
}

/// 屬性事件(變更通知或非同步讀取的回覆)裡的字串;沒有值或不是字串 = None。
/// `data` 必須是 mpv 事件的 mpv_event_property 指標(可以是空的),只在處理該事件期間有效。
pub unsafe fn prop_str(data: *const c_void) -> Option<String> {
    let ev = (data as *const EventProperty).as_ref()?;
    if ev.format != FMT_STRING || ev.data.is_null() {
        return None;
    }
    let p = *(ev.data as *const *const c_char);
    (!p.is_null()).then(|| CStr::from_ptr(p).to_string_lossy().into_owned())
}

/// 把 EV_PROPERTY_CHANGE(format = FMT_NODE)的 data 轉成 Value。
/// `data` 必須是 mpv 事件裡的 mpv_node 指標,只在處理該事件期間有效。
pub unsafe fn node_from_ptr(data: *const c_void) -> Value {
    if data.is_null() {
        return Value::None;
    }
    node_value(&*(data as *const Node), 0)
}

#[repr(C)]
pub(crate) struct RenderParam {
    kind: c_int,
    data: *mut c_void,
}

#[repr(C)]
struct OpenGlInitParams {
    get_proc_address: unsafe extern "C" fn(ctx: *mut c_void, name: *const c_char) -> *mut c_void,
    get_proc_address_ctx: *mut c_void,
}

#[repr(C)]
struct OpenGlFbo {
    fbo: c_int,
    w: c_int,
    h: c_int,
    internal_format: c_int,
}

macro_rules! api {
    ($($name:ident : $ty:ty),* $(,)?) => {
        #[allow(dead_code)]
        pub struct Api {
            _lib: Library,
            $(pub $name: $ty,)*
        }
        impl Api {
            unsafe fn load(lib: Library) -> Result<Self, String> {
                $(
                    let $name: $ty = *lib
                        .get::<$ty>(concat!(stringify!($name), "\0").as_bytes())
                        .map_err(|e| tf!("找不到函式 {}: {}", "Function {} not found: {}", stringify!($name), e))?;
                )*
                Ok(Self { _lib: lib, $($name,)* })
            }
        }
    };
}

api! {
    mpv_create: unsafe extern "C" fn() -> Handle,
    mpv_initialize: unsafe extern "C" fn(Handle) -> c_int,
    mpv_terminate_destroy: unsafe extern "C" fn(Handle),
    mpv_set_option_string: unsafe extern "C" fn(Handle, *const c_char, *const c_char) -> c_int,
    mpv_set_property_string: unsafe extern "C" fn(Handle, *const c_char, *const c_char) -> c_int,
    mpv_set_property: unsafe extern "C" fn(Handle, *const c_char, c_int, *mut c_void) -> c_int,
    mpv_set_property_async: unsafe extern "C" fn(Handle, u64, *const c_char, c_int, *mut c_void) -> c_int,
    mpv_get_property_async: unsafe extern "C" fn(Handle, u64, *const c_char, c_int) -> c_int,
    mpv_get_property: unsafe extern "C" fn(Handle, *const c_char, c_int, *mut c_void) -> c_int,
    mpv_get_property_string: unsafe extern "C" fn(Handle, *const c_char) -> *mut c_char,
    mpv_free: unsafe extern "C" fn(*mut c_void),
    mpv_free_node_contents: unsafe extern "C" fn(*mut Node),
    mpv_command: unsafe extern "C" fn(Handle, *mut *const c_char) -> c_int,
    mpv_command_async: unsafe extern "C" fn(Handle, u64, *mut *const c_char) -> c_int,
    mpv_request_log_messages: unsafe extern "C" fn(Handle, *const c_char) -> c_int,
    mpv_command_ret: unsafe extern "C" fn(Handle, *mut *const c_char, *mut Node) -> c_int,
    mpv_observe_property: unsafe extern "C" fn(Handle, u64, *const c_char, c_int) -> c_int,
    mpv_wait_event: unsafe extern "C" fn(Handle, c_double) -> *mut Event,
    mpv_set_wakeup_callback: unsafe extern "C" fn(Handle, Option<unsafe extern "C" fn(*mut c_void)>, *mut c_void),
    mpv_error_string: unsafe extern "C" fn(c_int) -> *const c_char,
    mpv_client_api_version: unsafe extern "C" fn() -> u64,
    mpv_render_context_create: unsafe extern "C" fn(*mut RenderCtx, Handle, *mut RenderParam) -> c_int,
    mpv_render_context_set_update_callback: unsafe extern "C" fn(RenderCtx, Option<unsafe extern "C" fn(*mut c_void)>, *mut c_void),
    mpv_render_context_update: unsafe extern "C" fn(RenderCtx) -> u64,
    mpv_render_context_render: unsafe extern "C" fn(RenderCtx, *mut RenderParam) -> c_int,
    mpv_render_context_free: unsafe extern "C" fn(RenderCtx),
}

/// 找到並載入 libmpv。回傳錯誤時附上已嘗試的位置,方便使用者排錯。
pub fn load_api() -> Result<Arc<Api>, String> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    let names: &[&str] = if cfg!(windows) {
        &["libmpv-2.dll", "mpv-2.dll", "mpv-1.dll", "libmpv.dll"]
    } else if cfg!(target_os = "macos") {
        &["libmpv.2.dylib", "libmpv.dylib"]
    } else {
        &["libmpv.so.2", "libmpv.so.1", "libmpv.so"]
    };
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            for n in names {
                candidates.push(dir.join(n));
            }
        }
    }
    // 非 Windows 才用系統搜尋路徑(Linux 的 libmpv 通常裝在系統目錄);
    // Windows 只從執行檔資料夾載入,避免從目前工作目錄載入被植入的 DLL
    if !cfg!(windows) {
        for n in names {
            candidates.push(PathBuf::from(n));
        }
    }
    let mut errs = Vec::new();
    for c in &candidates {
        // 只對存在的絕對路徑或單純檔名嘗試,避免無意義的錯誤訊息
        if c.is_absolute() && !c.exists() {
            continue;
        }
        match unsafe { Library::new(c) } {
            Ok(lib) => match unsafe { Api::load(lib) } {
                Ok(api) => return Ok(Arc::new(api)),
                Err(e) => errs.push(format!("{}: {}", c.display(), e)),
            },
            Err(e) => errs.push(format!("{}: {}", c.display(), e)),
        }
    }
    Err(tf!(
        "無法載入 libmpv。請確認 {} 與執行檔放在同一個資料夾。\n\n已嘗試:\n{}", "Can't load libmpv. Make sure {} is in the same folder as the program.\n\nTried:\n{}",
        names.join(" / "),
        errs.join("\n")
    ))
}

fn cstr(s: &str) -> CString {
    // 內部不應含 NUL;若含,截斷在第一個 NUL 之前
    let end = s.find('\0').unwrap_or(s.len());
    CString::new(&s[..end]).unwrap()
}

pub struct Mpv {
    pub api: Arc<Api>,
    pub h: Handle,
}

// mpv client API 本身是執行緒安全的(render context 的呼叫除外,那部分另外處理)。
unsafe impl Send for Mpv {}
unsafe impl Sync for Mpv {}

impl Mpv {
    pub fn new(api: Arc<Api>) -> Result<Self, String> {
        let h = unsafe { (api.mpv_create)() };
        if h.is_null() {
            return Err(t!("mpv_create 失敗", "mpv_create failed").into());
        }
        Ok(Self { api, h })
    }

    pub fn err_str(&self, code: c_int) -> String {
        unsafe {
            let p = (self.api.mpv_error_string)(code);
            if p.is_null() {
                tf!("錯誤碼 {code}", "error code {code}")
            } else {
                CStr::from_ptr(p).to_string_lossy().into_owned()
            }
        }
    }

    pub fn option(&self, name: &str, value: &str) {
        let (n, v) = (cstr(name), cstr(value));
        unsafe {
            (self.api.mpv_set_option_string)(self.h, n.as_ptr(), v.as_ptr());
        }
    }

    pub fn initialize(&self) -> Result<(), String> {
        let r = unsafe { (self.api.mpv_initialize)(self.h) };
        if r < 0 {
            Err(tf!("mpv_initialize 失敗: {}", "mpv_initialize failed: {}", self.err_str(r)))
        } else {
            Ok(())
        }
    }

    pub fn set_str(&self, name: &str, value: &str) -> bool {
        let (n, v) = (cstr(name), cstr(value));
        unsafe { (self.api.mpv_set_property_string)(self.h, n.as_ptr(), v.as_ptr()) >= 0 }
    }

    pub fn set_f64(&self, name: &str, value: f64) -> bool {
        let n = cstr(name);
        let mut v = value;
        unsafe {
            (self.api.mpv_set_property)(self.h, n.as_ptr(), FMT_DOUBLE, &mut v as *mut f64 as *mut c_void) >= 0
        }
    }

    /// 非同步設定(立刻返回,不等 mpv 核心處理)。播放高解析度影片時,
    /// 同步設定可能被核心卡住 20ms 以上,拖曳畫面時會造成頓挫。
    pub fn set_f64_async(&self, name: &str, value: f64) -> bool {
        let n = cstr(name);
        let mut v = value; // mpv 會在呼叫期間複製資料
        unsafe {
            (self.api.mpv_set_property_async)(self.h, 0, n.as_ptr(), FMT_DOUBLE, &mut v as *mut f64 as *mut c_void) >= 0
        }
    }

    /// 非同步設定字串屬性(立刻返回)。剛開檔時 mpv 核心忙著初始化解碼器,
    /// 同步呼叫會讓 UI 卡住數百毫秒,也會延後第一個畫面。
    pub fn set_str_async(&self, name: &str, value: &str) -> bool {
        let (n, v) = (cstr(name), cstr(value));
        let mut p: *const c_char = v.as_ptr(); // mpv 會在呼叫期間複製字串
        unsafe {
            (self.api.mpv_set_property_async)(self.h, 0, n.as_ptr(), FMT_STRING, &mut p as *mut *const c_char as *mut c_void) >= 0
        }
    }

    pub fn set_flag(&self, name: &str, value: bool) -> bool {
        let n = cstr(name);
        let mut v: c_int = value as c_int;
        unsafe {
            (self.api.mpv_set_property)(self.h, n.as_ptr(), FMT_FLAG, &mut v as *mut c_int as *mut c_void) >= 0
        }
    }

    pub fn get_f64(&self, name: &str) -> Option<f64> {
        let n = cstr(name);
        let mut v: f64 = 0.0;
        let r = unsafe {
            (self.api.mpv_get_property)(self.h, n.as_ptr(), FMT_DOUBLE, &mut v as *mut f64 as *mut c_void)
        };
        (r >= 0).then_some(v)
    }

    /// 非同步讀取字串屬性;結果以 EV_GET_PROPERTY_REPLY 事件送回(reply_userdata = ud)。
    pub fn get_string_async(&self, name: &str, ud: u64) {
        let n = cstr(name);
        unsafe {
            (self.api.mpv_get_property_async)(self.h, ud, n.as_ptr(), FMT_STRING);
        }
    }

    pub fn get_i64(&self, name: &str) -> Option<i64> {
        let n = cstr(name);
        let mut v: i64 = 0;
        let r = unsafe {
            (self.api.mpv_get_property)(self.h, n.as_ptr(), FMT_INT64, &mut v as *mut i64 as *mut c_void)
        };
        (r >= 0).then_some(v)
    }

    pub fn get_flag(&self, name: &str) -> Option<bool> {
        let n = cstr(name);
        let mut v: c_int = 0;
        let r = unsafe {
            (self.api.mpv_get_property)(self.h, n.as_ptr(), FMT_FLAG, &mut v as *mut c_int as *mut c_void)
        };
        (r >= 0).then_some(v != 0)
    }

    pub fn get_string(&self, name: &str) -> Option<String> {
        let n = cstr(name);
        unsafe {
            let p = (self.api.mpv_get_property_string)(self.h, n.as_ptr());
            if p.is_null() {
                return None;
            }
            let s = CStr::from_ptr(p).to_string_lossy().into_owned();
            (self.api.mpv_free)(p as *mut c_void);
            Some(s)
        }
    }

    pub fn observe(&self, id: u64, name: &str, format: c_int) {
        let n = cstr(name);
        unsafe {
            (self.api.mpv_observe_property)(self.h, id, n.as_ptr(), format);
        }
    }

    /// 同步執行 mpv 指令。成功回 Ok,失敗回錯誤說明。
    pub fn command(&self, args: &[&str]) -> Result<(), String> {
        let owned: Vec<CString> = args.iter().map(|a| cstr(a)).collect();
        let mut ptrs: Vec<*const c_char> = owned.iter().map(|c| c.as_ptr()).collect();
        ptrs.push(std::ptr::null());
        let r = unsafe { (self.api.mpv_command)(self.h, ptrs.as_mut_ptr()) };
        if r < 0 {
            Err(self.err_str(r))
        } else {
            Ok(())
        }
    }

    /// 非同步執行 mpv 指令(不等待結果)。用於 seek 等互動操作,避免播放高解析度
    /// 影片時 UI 執行緒被 mpv 核心卡住。
    pub fn command_async(&self, args: &[&str]) -> bool {
        let owned: Vec<CString> = args.iter().map(|a| cstr(a)).collect();
        let mut ptrs: Vec<*const c_char> = owned.iter().map(|c| c.as_ptr()).collect();
        ptrs.push(std::ptr::null());
        unsafe { (self.api.mpv_command_async)(self.h, 0, ptrs.as_mut_ptr()) >= 0 }
    }

    /// 要求 mpv 把指定等級以上的日誌以事件送出(例如 "error")。
    pub fn request_log(&self, level: &str) {
        let l = cstr(level);
        unsafe {
            (self.api.mpv_request_log_messages)(self.h, l.as_ptr());
        }
    }

    /// 執行 `screenshot-raw video`,回傳 (寬, 高, RGBA 資料)。
    pub fn screenshot_raw(&self) -> Result<(usize, usize, Vec<u8>), String> {
        let owned = [cstr("screenshot-raw"), cstr("video")];
        let mut ptrs: Vec<*const c_char> = owned.iter().map(|c| c.as_ptr()).collect();
        ptrs.push(std::ptr::null());
        let mut node = Node { u: NodeU { int64: 0 }, format: 0 };
        let r = unsafe { (self.api.mpv_command_ret)(self.h, ptrs.as_mut_ptr(), &mut node) };
        if r < 0 {
            return Err(self.err_str(r));
        }
        let out = unsafe { parse_screenshot_node(&node) };
        unsafe { (self.api.mpv_free_node_contents)(&mut node) };
        out
    }

    pub fn wait_event(&self, timeout: f64) -> Option<Event> {
        let p = unsafe { (self.api.mpv_wait_event)(self.h, timeout) };
        (!p.is_null()).then(|| unsafe { *p })
    }

    /// 設定喚醒回呼。`data` 必須在 mpv 存活期間保持有效。
    pub unsafe fn set_wakeup(&self, cb: unsafe extern "C" fn(*mut c_void), data: *mut c_void) {
        (self.api.mpv_set_wakeup_callback)(self.h, Some(cb), data);
    }
}

impl Drop for Mpv {
    fn drop(&mut self) {
        unsafe {
            (self.api.mpv_set_wakeup_callback)(self.h, None, std::ptr::null_mut());
            (self.api.mpv_terminate_destroy)(self.h);
        }
    }
}

unsafe fn parse_screenshot_node(node: &Node) -> Result<(usize, usize, Vec<u8>), String> {
    if node.format != FMT_NODE_MAP || node.u.list.is_null() {
        return Err(t!("screenshot-raw 回傳格式不是 map", "screenshot-raw didn't return a map").into());
    }
    let list = &*node.u.list;
    let (mut w, mut h, mut stride) = (0i64, 0i64, 0i64);
    let mut fmt = String::new();
    let mut data: Option<(*const u8, usize)> = None;
    if list.num > 0 && (list.keys.is_null() || list.values.is_null()) {
        return Err(t!("screenshot-raw 回傳資料不完整", "screenshot-raw returned incomplete data").into());
    }
    for i in 0..list.num.clamp(0, 64) as isize {
        let kp = *list.keys.offset(i);
        if kp.is_null() {
            continue;
        }
        let key = CStr::from_ptr(kp).to_string_lossy();
        let v = &*list.values.offset(i);
        match key.as_ref() {
            "w" if v.format == FMT_INT64 => w = v.u.int64,
            "h" if v.format == FMT_INT64 => h = v.u.int64,
            "stride" if v.format == FMT_INT64 => stride = v.u.int64,
            "format" if v.format == FMT_STRING && !v.u.string.is_null() => {
                fmt = CStr::from_ptr(v.u.string).to_string_lossy().into_owned()
            }
            "data" if v.format == FMT_BYTE_ARRAY && !v.u.ba.is_null() => {
                let ba = &*v.u.ba;
                data = Some((ba.data as *const u8, ba.size));
            }
            _ => {}
        }
    }
    let (ptr, size) = data.ok_or(t!("screenshot-raw 沒有資料", "screenshot-raw returned no data"))?;
    if ptr.is_null() || w <= 0 || h <= 0 || stride <= 0 {
        return Err(tf!("screenshot-raw 尺寸異常: {w}x{h} stride={stride}", "screenshot-raw has an unexpected size: {w}x{h} stride={stride}"));
    }
    let (w, h, stride) = (w as usize, h as usize, stride as usize);
    // 上限約 7000 萬像素(8K×8K),避免畸形影片讓程式配置數 GB 記憶體
    const MAX_PIXELS: usize = 70_000_000;
    let row_bytes = w.checked_mul(4);
    let need = stride.checked_mul(h);
    let ok = w <= 16384
        && h <= 16384
        && w * h <= MAX_PIXELS
        && matches!(row_bytes, Some(rb) if stride >= rb)
        && matches!(need, Some(n) if n <= size);
    if !ok {
        return Err(tf!("screenshot-raw 尺寸異常: {w}x{h} stride={stride} size={size}", "screenshot-raw has an unexpected size: {w}x{h} stride={stride} size={size}"));
    }
    let src = std::slice::from_raw_parts(ptr, size);
    let swap_rb = matches!(fmt.as_str(), "bgr0" | "bgra");
    if !swap_rb && !matches!(fmt.as_str(), "rgb0" | "rgba") {
        return Err(tf!("不支援的 screenshot 格式: {fmt}", "Unsupported screenshot format: {fmt}"));
    }
    let mut out = vec![255u8; w * h * 4];
    for y in 0..h {
        let row = &src[y * stride..y * stride + w * 4];
        let dst = &mut out[y * w * 4..(y + 1) * w * 4];
        for x in 0..w {
            let (a, b, c) = (row[x * 4], row[x * 4 + 1], row[x * 4 + 2]);
            if swap_rb {
                dst[x * 4] = c;
                dst[x * 4 + 1] = b;
                dst[x * 4 + 2] = a;
            } else {
                dst[x * 4] = a;
                dst[x * 4 + 1] = b;
                dst[x * 4 + 2] = c;
            }
        }
    }
    Ok((w, h, out))
}

// ---------------------------------------------------------------------------
// OpenGL render context
// ---------------------------------------------------------------------------

type GetProc = Arc<dyn Fn(&CStr) -> *const c_void + Send + Sync>;

pub struct RenderContext {
    api: Arc<Api>,
    ctx: RenderCtx,
    get_proc: *mut GetProc,
    _mpv: Arc<Mpv>,
    /// 渲染目標 FBO 的 GL internalformat(0 = 未知),讓 mpv 的 dither-depth=auto 知道位元深度
    fbo_format: std::sync::atomic::AtomicI32,
}

// 只在擁有 GL context 的那條執行緒上使用(本程式只有主執行緒)。
unsafe impl Send for RenderContext {}

unsafe extern "C" fn gl_get_proc(ctx: *mut c_void, name: *const c_char) -> *mut c_void {
    if ctx.is_null() || name.is_null() {
        return std::ptr::null_mut();
    }
    let f = &*(ctx as *const GetProc);
    f(CStr::from_ptr(name)) as *mut c_void
}

impl RenderContext {
    /// 必須在 GL context 為 current 的情況下呼叫。
    /// 持有 `Arc<Mpv>` 確保 `mpv_render_context_free` 一定在 `mpv_terminate_destroy` 之前執行;
    /// `get_proc` 由 `RenderContext` 持有,於 `mpv_render_context_free` 之後(或建立失敗時)釋放。
    pub fn new(mpv: Arc<Mpv>, get_proc: GetProc) -> Result<Self, String> {
        let api = mpv.api.clone();
        let mut ctx: RenderCtx = std::ptr::null_mut();
        let holder = Box::into_raw(Box::new(get_proc));
        let mut init = OpenGlInitParams {
            get_proc_address: gl_get_proc,
            get_proc_address_ctx: holder as *mut c_void,
        };
        let api_type = cstr("opengl");
        let mut params = [
            RenderParam { kind: RP_API_TYPE, data: api_type.as_ptr() as *mut c_void },
            RenderParam { kind: RP_OPENGL_INIT_PARAMS, data: &mut init as *mut _ as *mut c_void },
            RenderParam { kind: 0, data: std::ptr::null_mut() },
        ];
        let r = unsafe { (api.mpv_render_context_create)(&mut ctx, mpv.h, params.as_mut_ptr()) };
        if r < 0 || ctx.is_null() {
            unsafe { drop(Box::from_raw(holder)) };
            return Err(tf!("mpv_render_context_create 失敗: {}", "mpv_render_context_create failed: {}", mpv.err_str(r)));
        }
        Ok(Self { api, ctx, get_proc: holder, _mpv: mpv, fbo_format: std::sync::atomic::AtomicI32::new(0) })
    }

    pub unsafe fn set_update_callback(&self, cb: unsafe extern "C" fn(*mut c_void), data: *mut c_void) {
        (self.api.mpv_render_context_set_update_callback)(self.ctx, Some(cb), data);
    }

    pub fn set_fbo_format(&self, internal_format: u32) {
        self.fbo_format.store(internal_format as i32, std::sync::atomic::Ordering::Relaxed);
    }

    pub fn update_flags(&self) -> u64 {
        unsafe { (self.api.mpv_render_context_update)(self.ctx) }
    }

    /// 繪製到指定的 FBO。`flip_y` 讓輸出上下顛倒,配合 egui 取樣紋理的方向。
    pub fn render(&self, fbo: i32, w: i32, h: i32) -> Result<(), String> {
        self.render_impl(fbo, w, h, false)
    }

    /// 取走 mpv 準備好的畫面但不繪製(視窗最小化時)。
    /// 沒人取走畫面時,mpv 會一直等最後一格畫面「顯示」,檔案就播不完、不會接下一個
    pub fn skip_frame(&self, fbo: i32, w: i32, h: i32) -> Result<(), String> {
        self.render_impl(fbo, w, h, true)
    }

    fn render_impl(&self, fbo: i32, w: i32, h: i32, skip: bool) -> Result<(), String> {
        let mut fbo_p = OpenGlFbo { fbo, w, h, internal_format: self.fbo_format.load(std::sync::atomic::Ordering::Relaxed) };
        let mut flip: c_int = 0;
        let mut block: c_int = 0;
        let mut skip: c_int = skip as c_int;
        let mut params = [
            RenderParam { kind: RP_OPENGL_FBO, data: &mut fbo_p as *mut _ as *mut c_void },
            RenderParam { kind: RP_FLIP_Y, data: &mut flip as *mut _ as *mut c_void },
            RenderParam { kind: RP_BLOCK_FOR_TARGET_TIME, data: &mut block as *mut _ as *mut c_void },
            RenderParam { kind: RP_SKIP_RENDERING, data: &mut skip as *mut _ as *mut c_void },
            RenderParam { kind: 0, data: std::ptr::null_mut() },
        ];
        let r = unsafe { (self.api.mpv_render_context_render)(self.ctx, params.as_mut_ptr()) };
        if r < 0 {
            Err(tf!("render 失敗 ({r})", "render failed ({r})"))
        } else {
            Ok(())
        }
    }
}

impl Drop for RenderContext {
    fn drop(&mut self) {
        unsafe {
            (self.api.mpv_render_context_set_update_callback)(self.ctx, None, std::ptr::null_mut());
            (self.api.mpv_render_context_free)(self.ctx);
            if !self.get_proc.is_null() {
                drop(Box::from_raw(self.get_proc));
            }
        }
    }
}
