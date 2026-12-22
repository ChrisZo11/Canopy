use crate::config;
use crate::gfx::icons;
use crate::msg::WM_APP_SYSTRAY_UPDATED;
use crate::taskbar;
use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::collections::HashSet;
use std::ffi::c_void;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicIsize, AtomicU32, AtomicU64, Ordering};
use std::sync::Mutex;
use tiny_skia::Pixmap;
use windows::core::w;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    DeleteObject, GetDC, GetDIBits, GetObjectW, ReleaseDC, BITMAP, BITMAPINFO, BITMAPINFOHEADER,
    BI_RGB, DIB_RGB_COLORS, HBITMAP,
};
use windows::Win32::System::DataExchange::COPYDATASTRUCT;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::SystemInformation::GetTickCount64;
use windows::Win32::System::Threading::{
    GetCurrentProcessId, OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::Shell::{
    NIF_GUID, NIF_ICON, NIF_MESSAGE, NIF_STATE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY,
    NIM_SETVERSION, NIS_HIDDEN,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, ChangeWindowMessageFilterEx, CreateWindowExW, DefWindowProcW,
    DestroyWindow, FindWindowExW, GetCursorPos, GetIconInfo, GetWindowThreadProcessId, IsWindow,
    KillTimer, PostMessageW, RegisterClassExW, RegisterWindowMessageW, SendMessageTimeoutW,
    SendNotifyMessageW, SetTimer, SetWindowPos, ASFW_ANY, HWND_BROADCAST, HWND_MESSAGE,
    HWND_TOPMOST, ICONINFO, MSGFLT_ALLOW, SMTO_ABORTIFHUNG, SMTO_NORMAL, SWP_NOACTIVATE,
    SWP_NOMOVE, SWP_NOSIZE, WM_COMMAND, WM_COPYDATA, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN,
    WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MBUTTONUP, WM_RBUTTONDOWN, WM_RBUTTONUP, WM_TIMER, WM_USER,
    WNDCLASSEXW, WS_CHILD, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

const SHELLTRAYDATA_MAGIC: u32 = 0x34753423;
const NIN_SELECT: u32 = 0x0400;
const WM_CONTEXTMENU: u32 = 0x007B;
const WM_APP_LIMIT: u32 = 0x8000;
const TIMER_SNAPSHOT_DEBOUNCE: usize = 1;
const SNAPSHOT_DEBOUNCE_MS: u32 = 300;
const MAX_DISPLAY_NAME_CHARS: usize = 64;

static CORE_HWND: AtomicIsize = AtomicIsize::new(0);
static PROXY_HWND: AtomicIsize = AtomicIsize::new(0);
static TASKBAR_CREATED_MSG: AtomicU32 = AtomicU32::new(0);
static LAST_SELF_BROADCAST_MS: AtomicU64 = AtomicU64::new(0);
static NEXT_ICON_KEY: AtomicU64 = AtomicU64::new(1);
static SNAPSHOT_WRITE_LOCK: Mutex<()> = Mutex::new(());
static SNAPSHOT_GEN: AtomicU64 = AtomicU64::new(0);

#[derive(Clone)]
pub struct TrayAppIcon {
    pub key: u64,
    pub hwnd: HWND,
    pub uid: u32,
    pub guid: [u8; 16],
    pub has_guid: bool,
    pub callback_msg: u32,
    pub version: u32,
    pub tooltip: String,
    pub app_id: String,
    pub exe_path: Option<String>,
    pub display_name: String,
    pub hidden: bool,
    pub icon: Pixmap,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeTrayEntry {
    pub app_id: String,
    pub display_name: String,
    pub tooltip: String,
    pub exe_path: Option<String>,
    pub icon_cache_path: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayClickKind {
    Left,
    DoubleLeft,
    Right,
    Middle,
}

struct SystrayStore {
    icons: Vec<TrayAppIcon>,
    anchor_rect: RECT,
    last_icon_rect: RECT,
    last_icon_rect_ms: u64,
}

impl Default for SystrayStore {
    fn default() -> Self {
        Self {
            icons: Vec::new(),
            anchor_rect: RECT::default(),
            last_icon_rect: RECT::default(),
            last_icon_rect_ms: 0,
        }
    }
}

thread_local! {
    static STORE: RefCell<SystrayStore> = RefCell::new(SystrayStore::default());
}

pub fn init(core_hwnd: HWND) -> Result<(), String> {
    if PROXY_HWND.load(Ordering::Acquire) != 0 {
        return Ok(());
    }
    CORE_HWND.store(core_hwnd.0 as isize, Ordering::Release);

    unsafe {
        let tb_msg = RegisterWindowMessageW(w!("TaskbarCreated"));
        TASKBAR_CREATED_MSG.store(tb_msg, Ordering::Release);

        let hinst = GetModuleHandleW(None).map_err(|e| e.to_string())?;
        let tray_cls = w!("Shell_TrayWnd");
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(systray_proxy_wndproc),
            hInstance: hinst.into(),
            lpszClassName: tray_cls,
            ..Default::default()
        };
        let _ = RegisterClassExW(&wc);

        let proxy_hwnd = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TOPMOST,
            tray_cls,
            w!("Canopy Systray Proxy"),
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            hinst,
            None,
        )
        .map_err(|e| format!("CreateWindowExW(Shell_TrayWnd) failed: {e}"))?;

        PROXY_HWND.store(proxy_hwnd.0 as isize, Ordering::Release);

        let _ = SetWindowPos(
            proxy_hwnd,
            HWND_TOPMOST,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        );

        let notify_cls = w!("TrayNotifyWnd");
        let notify_wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(notify_child_wndproc),
            hInstance: hinst.into(),
            lpszClassName: notify_cls,
            ..Default::default()
        };
        let _ = RegisterClassExW(&notify_wc);
        let _ = CreateWindowExW(
            Default::default(),
            notify_cls,
            w!(""),
            WS_CHILD,
            0,
            0,
            0,
            0,
            proxy_hwnd,
            None,
            hinst,
            None,
        );

        let _ = ChangeWindowMessageFilterEx(proxy_hwnd, WM_COPYDATA, MSGFLT_ALLOW, None);
        if tb_msg != 0 {
            let _ = ChangeWindowMessageFilterEx(proxy_hwnd, tb_msg, MSGFLT_ALLOW, None);
            broadcast_taskbar_created(tb_msg);
        }
    }

    schedule_snapshot_write();
    log::info!("Systray proxy initialized");
    Ok(())
}

pub fn destroy() {
    let raw = PROXY_HWND.swap(0, Ordering::AcqRel);
    if raw != 0 {
        let hwnd = HWND(raw as *mut c_void);
        unsafe {
            let _ = KillTimer(hwnd, TIMER_SNAPSHOT_DEBOUNCE);
            let _ = DestroyWindow(hwnd);
        }
    }
    STORE.with(|s| {
        if let Ok(mut g) = s.try_borrow_mut() {
            g.icons.clear();
            g.anchor_rect = RECT::default();
            g.last_icon_rect = RECT::default();
            g.last_icon_rect_ms = 0;
        }
    });
}

pub fn is_recent_self_broadcast() -> bool {
    let last = LAST_SELF_BROADCAST_MS.load(Ordering::Acquire);
    if last == 0 {
        return false;
    }
    let now = unsafe { GetTickCount64() };
    now.saturating_sub(last) < 1500
}

pub fn on_explorer_restarted() {
    raise_proxy_topmost();
    if prune_dead() {
        notify_updated();
    }
}

fn broadcast_taskbar_created(tb_msg: u32) {
    if tb_msg == 0 {
        return;
    }
    raise_proxy_topmost();
    unsafe {
        LAST_SELF_BROADCAST_MS.store(GetTickCount64(), Ordering::Release);
        let _ = SendNotifyMessageW(HWND_BROADCAST, tb_msg, WPARAM(0), LPARAM(0));

        let self_pid = GetCurrentProcessId();
        let mut cur = HWND::default();
        for _ in 0..4096 {
            let Ok(next) = FindWindowExW(HWND_MESSAGE, cur, None, None) else {
                break;
            };
            if next.is_invalid() {
                break;
            }
            cur = next;
            let mut pid: u32 = 0;
            GetWindowThreadProcessId(next, Some(&mut pid));
            if pid == self_pid {
                continue;
            }
            let _ = SendNotifyMessageW(next, tb_msg, WPARAM(0), LPARAM(0));
        }
    }
}

pub fn refresh() {
    let pruned = prune_dead();
    let tb_msg = TASKBAR_CREATED_MSG.load(Ordering::Acquire);
    broadcast_taskbar_created(tb_msg);
    schedule_snapshot_write();
    if pruned {
        notify_updated();
    }
}

pub fn prune_dead() -> bool {
    let removed = STORE.with(|s| {
        let Ok(mut g) = s.try_borrow_mut() else {
            return false;
        };
        let before = g.icons.len();
        g.icons
            .retain(|item| unsafe { IsWindow(item.hwnd).as_bool() });
        g.icons.len() != before
    });
    if removed {
        schedule_snapshot_write();
    }
    removed
}

pub fn snapshot() -> Vec<TrayAppIcon> {
    STORE.with(|s| {
        let Ok(g) = s.try_borrow() else {
            return Vec::new();
        };
        g.icons
            .iter()
            .filter(|item| !item.hidden && unsafe { IsWindow(item.hwnd).as_bool() })
            .cloned()
            .collect()
    })
}

#[allow(dead_code)]
pub fn icon_by_key(key: u64) -> Option<TrayAppIcon> {
    STORE.with(|s| {
        let Ok(g) = s.try_borrow() else {
            return None;
        };
        g.icons
            .iter()
            .find(|item| item.key == key && unsafe { IsWindow(item.hwnd).as_bool() })
            .cloned()
    })
}

pub fn load_runtime_tray_snapshot() -> Vec<RuntimeTrayEntry> {
    let path = runtime_tray_path();
    let Ok(text) = fs::read_to_string(path) else {
        return Vec::new();
    };
    serde_json::from_str::<Vec<RuntimeTrayEntry>>(&text).unwrap_or_default()
}

pub fn derive_app_id(
    has_guid: bool,
    guid: &[u8; 16],
    exe_path: Option<&str>,
    uid: u32,
    tooltip: &str,
) -> String {
    if has_guid && guid.iter().any(|&b| b != 0) {
        let mut hex = String::with_capacity(32);
        for b in guid {
            let _ = write!(&mut hex, "{b:02x}");
        }
        return format!("guid:{hex}");
    }
    if let Some(filename) = exe_path
        .and_then(|p| Path::new(p).file_name())
        .and_then(|s| s.to_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return format!("exe:{}:{uid}", filename.to_ascii_lowercase());
    }
    if let Some(first_line) = first_non_empty_line(tooltip) {
        return format!("tip:{}", first_line.to_ascii_lowercase());
    }
    format!("uid:{uid}")
}

pub fn derive_display_name(tooltip: &str, exe_path: Option<&str>) -> String {
    if let Some(line) = first_non_empty_line(tooltip) {
        if line.chars().any(|c| c.is_alphanumeric()) {
            return truncate_chars(line, MAX_DISPLAY_NAME_CHARS);
        }
    }
    if let Some(stem) = exe_path.and_then(format_exe_stem) {
        return truncate_chars(&stem, MAX_DISPLAY_NAME_CHARS);
    }
    "Tray App".to_string()
}

#[allow(dead_code)]
pub fn set_anchor_rect(rect: RECT) {
    STORE.with(|s| {
        if let Ok(mut g) = s.try_borrow_mut() {
            g.anchor_rect = rect;
        }
    });
}

pub fn set_last_icon_rect(rect: RECT) {
    let now = unsafe { GetTickCount64() };
    STORE.with(|s| {
        if let Ok(mut g) = s.try_borrow_mut() {
            g.last_icon_rect = rect;
            g.last_icon_rect_ms = now;
        }
    });
}

pub fn send_click(key: u64, kind: TrayClickKind, tile_screen_rect: RECT) -> bool {
    let found = STORE.with(|s| {
        let Ok(g) = s.try_borrow() else {
            return None;
        };
        g.icons
            .iter()
            .find(|item| item.key == key)
            .map(|item| (item.hwnd, item.uid, item.callback_msg, item.version))
    });

    let Some((hwnd, uid, callback_msg, version)) = found else {
        if prune_dead() {
            notify_updated();
        }
        return false;
    };

    if !unsafe { IsWindow(hwnd).as_bool() } {
        if prune_dead() {
            notify_updated();
        }
        return false;
    }

    set_last_icon_rect(tile_screen_rect);

    if callback_msg == 0 {
        return false;
    }

    unsafe {
        let mut pid: u32 = 0;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid != 0 {
            let _ = AllowSetForegroundWindow(pid);
        } else {
            let _ = AllowSetForegroundWindow(ASFW_ANY);
        }

        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);

        if version >= 4 {
            let wp = WPARAM(pack_u16(pt.x, pt.y));
            let lp = |m: u32| LPARAM(pack_u16(m as i32, uid as i32) as isize);
            match kind {
                TrayClickKind::Left => {
                    let _ = PostMessageW(hwnd, callback_msg, wp, lp(WM_LBUTTONDOWN));
                    let _ = PostMessageW(hwnd, callback_msg, wp, lp(WM_LBUTTONUP));
                    let _ = PostMessageW(hwnd, callback_msg, wp, lp(NIN_SELECT));
                }
                TrayClickKind::DoubleLeft => {
                    let _ = PostMessageW(hwnd, callback_msg, wp, lp(WM_LBUTTONDBLCLK));
                }
                TrayClickKind::Right => {
                    let _ = PostMessageW(hwnd, callback_msg, wp, lp(WM_RBUTTONDOWN));
                    let _ = PostMessageW(hwnd, callback_msg, wp, lp(WM_RBUTTONUP));
                    let _ = PostMessageW(hwnd, callback_msg, wp, lp(WM_CONTEXTMENU));
                }
                TrayClickKind::Middle => {
                    let _ = PostMessageW(hwnd, callback_msg, wp, lp(WM_MBUTTONDOWN));
                    let _ = PostMessageW(hwnd, callback_msg, wp, lp(WM_MBUTTONUP));
                }
            }
        } else {
            let wp = WPARAM(uid as usize);
            match kind {
                TrayClickKind::Left => {
                    let _ = PostMessageW(hwnd, callback_msg, wp, LPARAM(WM_LBUTTONDOWN as isize));
                    let _ = PostMessageW(hwnd, callback_msg, wp, LPARAM(WM_LBUTTONUP as isize));
                    if version == 3 {
                        let _ = PostMessageW(hwnd, callback_msg, wp, LPARAM(NIN_SELECT as isize));
                    }
                }
                TrayClickKind::DoubleLeft => {
                    let _ = PostMessageW(hwnd, callback_msg, wp, LPARAM(WM_LBUTTONDBLCLK as isize));
                }
                TrayClickKind::Right => {
                    let _ = PostMessageW(hwnd, callback_msg, wp, LPARAM(WM_RBUTTONDOWN as isize));
                    let _ = PostMessageW(hwnd, callback_msg, wp, LPARAM(WM_RBUTTONUP as isize));
                    if version == 3 {
                        let _ =
                            PostMessageW(hwnd, callback_msg, wp, LPARAM(WM_CONTEXTMENU as isize));
                    }
                }
                TrayClickKind::Middle => {
                    let _ = PostMessageW(hwnd, callback_msg, wp, LPARAM(WM_MBUTTONDOWN as isize));
                    let _ = PostMessageW(hwnd, callback_msg, wp, LPARAM(WM_MBUTTONUP as isize));
                }
            }
        }
    }

    true
}

fn raise_proxy_topmost() {
    let raw = PROXY_HWND.load(Ordering::Acquire);
    if raw != 0 {
        let hwnd = HWND(raw as *mut c_void);
        unsafe {
            let _ = SetWindowPos(
                hwnd,
                HWND_TOPMOST,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
        }
    }
}

fn notify_updated() {
    let raw = CORE_HWND.load(Ordering::Acquire);
    if raw != 0 {
        let core = HWND(raw as *mut c_void);
        unsafe {
            let _ = PostMessageW(core, WM_APP_SYSTRAY_UPDATED, WPARAM(0), LPARAM(0));
        }
    }
}

fn runtime_tray_path() -> PathBuf {
    config::app_data_dir().join("runtime_tray.json")
}

fn tray_cache_dir() -> PathBuf {
    config::app_data_dir().join("tray_cache")
}

fn schedule_snapshot_write() {
    let raw = PROXY_HWND.load(Ordering::Acquire);
    if raw != 0 {
        let hwnd = HWND(raw as *mut c_void);
        unsafe {
            let _ = SetTimer(hwnd, TIMER_SNAPSHOT_DEBOUNCE, SNAPSHOT_DEBOUNCE_MS, None);
        }
    }
}

struct PendingSnapshotItem {
    app_id: String,
    display_name: String,
    tooltip: String,
    exe_path: Option<String>,
    icon: Pixmap,
}

fn flush_runtime_tray_snapshot() {
    let items: Vec<PendingSnapshotItem> = snapshot()
        .into_iter()
        .map(|it| PendingSnapshotItem {
            app_id: it.app_id,
            display_name: it.display_name,
            tooltip: it.tooltip,
            exe_path: it.exe_path,
            icon: it.icon,
        })
        .collect();

    let gen = SNAPSHOT_GEN.fetch_add(1, Ordering::AcqRel) + 1;
    let _ = std::thread::Builder::new()
        .name("tray-snapshot".to_string())
        .spawn(move || {
            let Ok(_guard) = SNAPSHOT_WRITE_LOCK.lock() else {
                return;
            };
            if SNAPSHOT_GEN.load(Ordering::Acquire) != gen {
                return;
            }
            write_runtime_tray_snapshot(&items);
        });
}

fn fnv1a_64_pixmap(pm: &Pixmap) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in pm.width().to_le_bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    for b in pm.height().to_le_bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    for &b in pm.data() {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

fn write_runtime_tray_snapshot(items: &[PendingSnapshotItem]) {
    let app_dir = config::app_data_dir();
    if let Err(e) = fs::create_dir_all(&app_dir) {
        log::warn!("Failed to create Canopy app data dir for tray snapshot: {e}");
        return;
    }
    let cache_dir = tray_cache_dir();
    if let Err(e) = fs::create_dir_all(&cache_dir) {
        log::warn!("Failed to create tray_cache dir: {e}");
    }

    let mut active_files = HashSet::new();
    let mut entries = Vec::with_capacity(items.len());

    for item in items {
        let resized = if item.icon.width() == 32 && item.icon.height() == 32 {
            None
        } else {
            resample_pixmap_box(&item.icon, 32, 32)
        };
        let pm = resized.as_ref().unwrap_or(&item.icon);
        let hash = fnv1a_64_pixmap(pm);
        let file_name = format!("{hash:016x}.png");
        let file_path = cache_dir.join(&file_name);

        let exists = fs::metadata(&file_path)
            .map(|m| m.is_file() && m.len() > 0)
            .unwrap_or(false);
        let ok = if exists {
            true
        } else {
            match pm.save_png(&file_path) {
                Ok(()) => true,
                Err(e) => {
                    log::warn!("Failed to cache tray icon PNG {}: {e}", file_path.display());
                    false
                }
            }
        };

        let icon_cache_path = if ok {
            active_files.insert(file_name);
            Some(file_path.to_string_lossy().into_owned())
        } else {
            None
        };

        entries.push(RuntimeTrayEntry {
            app_id: item.app_id.clone(),
            display_name: item.display_name.clone(),
            tooltip: item.tooltip.clone(),
            exe_path: item.exe_path.clone(),
            icon_cache_path,
        });
    }

    if let Ok(dir_entries) = fs::read_dir(&cache_dir) {
        for entry in dir_entries.flatten() {
            let path = entry.path();
            if path.is_file()
                && path
                    .extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| e.eq_ignore_ascii_case("png"))
            {
                if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
                    if !active_files.contains(name) {
                        let _ = fs::remove_file(&path);
                    }
                }
            }
        }
    }

    let json = match serde_json::to_string_pretty(&entries) {
        Ok(j) => j,
        Err(e) => {
            log::warn!("Failed to serialize runtime_tray.json: {e}");
            return;
        }
    };

    let tmp_path = app_dir.join("runtime_tray.json.tmp");
    let final_path = runtime_tray_path();
    if let Err(e) = fs::write(&tmp_path, json) {
        log::warn!("Failed to write runtime_tray.json.tmp: {e}");
        return;
    }
    if let Err(e) = fs::rename(&tmp_path, &final_path) {
        log::warn!("Failed to replace runtime_tray.json: {e}");
        let _ = fs::remove_file(&tmp_path);
    }
}

fn first_non_empty_line(s: &str) -> Option<&str> {
    s.lines().map(str::trim).find(|l| !l.is_empty())
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max_chars.saturating_sub(1)).collect();
    let trimmed_len = out.trim_end().len();
    out.truncate(trimmed_len);
    out.push('…');
    out
}

fn format_exe_stem(exe_path: &str) -> Option<String> {
    let stem = Path::new(exe_path).file_stem()?.to_str()?.trim();
    if stem.is_empty() {
        return None;
    }
    let replaced = stem.replace(['_', '-'], " ");
    let words: Vec<String> = replaced
        .split_whitespace()
        .filter_map(|w| {
            let mut chars = w.chars();
            chars
                .next()
                .map(|first| format!("{}{}", first.to_uppercase(), chars.as_str()))
        })
        .collect();
    if words.is_empty() {
        None
    } else {
        Some(words.join(" "))
    }
}

#[inline]
fn pack_u16(lo: i32, hi: i32) -> usize {
    ((lo as u16) as usize) | (((hi as u16) as usize) << 16)
}

#[inline]
fn read_u32(bytes: &[u8], off: usize) -> Option<u32> {
    let slice = bytes.get(off..off + 4)?;
    Some(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

#[inline]
fn read_u64(bytes: &[u8], off: usize) -> Option<u64> {
    let slice = bytes.get(off..off + 8)?;
    Some(u64::from_le_bytes([
        slice[0], slice[1], slice[2], slice[3], slice[4], slice[5], slice[6], slice[7],
    ]))
}

fn decode_utf16_z(bytes: &[u8]) -> String {
    let mut units = Vec::with_capacity(bytes.len() / 2);
    for pair in bytes.chunks_exact(2) {
        let u = u16::from_le_bytes([pair[0], pair[1]]);
        if u == 0 {
            break;
        }
        units.push(u);
    }
    String::from_utf16_lossy(&units).trim().to_string()
}

#[inline]
fn is_non_empty_rect(r: RECT) -> bool {
    r.right > r.left && r.bottom > r.top
}

fn query_exe_path(hwnd: HWND) -> Option<String> {
    unsafe {
        let mut pid: u32 = 0;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == 0 {
            return None;
        }
        let Ok(proc_h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return None;
        };
        let mut buf = [0u16; 512];
        let mut size = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(
            proc_h,
            PROCESS_NAME_WIN32,
            windows::core::PWSTR(buf.as_mut_ptr()),
            &mut size,
        );
        let _ = windows::Win32::Foundation::CloseHandle(proc_h);
        if ok.is_ok() && size > 0 {
            Some(String::from_utf16_lossy(&buf[..size as usize]))
        } else {
            None
        }
    }
}

fn exe_icon_for_path(exe_path: Option<&str>, tooltip: &str) -> Pixmap {
    if let Some(path) = exe_path {
        let fallback = if tooltip.is_empty() {
            derive_display_name("", Some(path))
        } else {
            tooltip.to_string()
        };
        return icons::get_icon(path, &fallback);
    }
    let fallback = if tooltip.is_empty() {
        "T".to_string()
    } else {
        tooltip.to_string()
    };
    icons::make_fallback_icon(&fallback, 64)
}

unsafe fn forward_to_explorer(
    self_hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> Option<LRESULT> {
    let exp = taskbar::find_explorer_taskbar()?;
    if exp == self_hwnd {
        return None;
    }
    let mut res: usize = 0;
    let ok = SendMessageTimeoutW(
        exp,
        msg,
        wparam,
        lparam,
        SMTO_ABORTIFHUNG | SMTO_NORMAL,
        200,
        Some(&mut res),
    );
    if ok.0 != 0 {
        Some(LRESULT(res as isize))
    } else {
        None
    }
}

struct ParsedNid {
    hwnd: HWND,
    uid: u32,
    flags: u32,
    callback_msg: u32,
    hicon_raw: isize,
    tooltip: String,
    state: u32,
    state_mask: u32,
    version: u32,
    guid: [u8; 16],
    has_guid_field: bool,
    has_version_field: bool,
}

fn parse_nid(nid: &[u8]) -> Option<ParsedNid> {
    let cb_size = read_u32(nid, 0)?;
    if cb_size == 976 && nid.len() >= 40 {
        let hwnd_raw = read_u64(nid, 8)? as isize;
        let uid = read_u32(nid, 16)?;
        let flags = read_u32(nid, 20)?;
        let callback_msg = read_u32(nid, 24)?;
        let hicon_raw = read_u64(nid, 32)? as isize;
        let tooltip = if nid.len() >= 296 {
            decode_utf16_z(&nid[40..296])
        } else {
            String::new()
        };
        let state = read_u32(nid, 296).unwrap_or(0);
        let state_mask = read_u32(nid, 300).unwrap_or(0);
        let (version, has_version_field) = match read_u32(nid, 816) {
            Some(v) => (v, true),
            None => (0, false),
        };
        let mut guid = [0u8; 16];
        let has_guid_field = if let Some(gs) = nid.get(952..968) {
            guid.copy_from_slice(gs);
            true
        } else {
            false
        };
        Some(ParsedNid {
            hwnd: HWND(hwnd_raw as *mut c_void),
            uid,
            flags,
            callback_msg,
            hicon_raw,
            tooltip,
            state,
            state_mask,
            version,
            guid,
            has_guid_field,
            has_version_field,
        })
    } else if nid.len() >= 24 {
        let hwnd_u32 = read_u32(nid, 4)?;
        let hwnd_raw = (hwnd_u32 as i32) as isize;
        let uid = read_u32(nid, 8)?;
        let flags = read_u32(nid, 12)?;
        let callback_msg = read_u32(nid, 16)?;
        let hicon_u32 = read_u32(nid, 20)?;
        let hicon_raw = (hicon_u32 as i32) as isize;

        let tip_end = if cb_size <= 160 { 152 } else { 280 };
        let tooltip = if let Some(ts) = nid.get(24..tip_end) {
            decode_utf16_z(ts)
        } else if nid.len() > 24 {
            let end = nid.len().min(tip_end);
            decode_utf16_z(&nid[24..end])
        } else {
            String::new()
        };

        let (state, state_mask) = if cb_size >= 288 && nid.len() >= 288 {
            (
                read_u32(nid, 280).unwrap_or(0),
                read_u32(nid, 284).unwrap_or(0),
            )
        } else {
            (0, 0)
        };
        let (version, has_version_field) = if cb_size >= 804 && nid.len() >= 804 {
            match read_u32(nid, 800) {
                Some(v) => (v, true),
                None => (0, false),
            }
        } else {
            (0, false)
        };
        let mut guid = [0u8; 16];
        let has_guid_field = if cb_size >= 952 {
            if let Some(gs) = nid.get(936..952) {
                guid.copy_from_slice(gs);
                true
            } else {
                false
            }
        } else {
            false
        };

        Some(ParsedNid {
            hwnd: HWND(hwnd_raw as *mut c_void),
            uid,
            flags,
            callback_msg,
            hicon_raw,
            tooltip,
            state,
            state_mask,
            version,
            guid,
            has_guid_field,
            has_version_field,
        })
    } else {
        None
    }
}

fn handle_notify_icon_copydata(bytes: &[u8]) -> bool {
    if bytes.len() < 32 {
        return false;
    }
    let Some(magic) = read_u32(bytes, 0) else {
        return false;
    };
    if magic != SHELLTRAYDATA_MAGIC {
        return false;
    }
    let Some(dw_message) = read_u32(bytes, 4) else {
        return false;
    };
    let Some(parsed) = parse_nid(&bytes[8..]) else {
        return false;
    };

    if parsed.hwnd.is_invalid() {
        return false;
    }
    let core_raw = CORE_HWND.load(Ordering::Acquire);
    if core_raw != 0 && parsed.hwnd.0 as isize == core_raw {
        return false;
    }

    let queried_exe_path = if dw_message == NIM_ADD.0 || dw_message == NIM_MODIFY.0 {
        query_exe_path(parsed.hwnd)
    } else {
        None
    };

    let extracted_pixmap = if (dw_message == NIM_ADD.0 || dw_message == NIM_MODIFY.0)
        && (parsed.flags & NIF_ICON.0) != 0
        && parsed.hicon_raw != 0
    {
        hicon_to_pixmap(windows::Win32::UI::WindowsAndMessaging::HICON(
            parsed.hicon_raw as *mut c_void,
        ))
        .map(|pm| upgrade_tray_icon_if_matching(pm, queried_exe_path.as_deref()))
    } else {
        None
    };

    let has_guid = parsed.has_guid_field
        && (parsed.flags & NIF_GUID.0) != 0
        && parsed.guid.iter().any(|&b| b != 0);

    let (changed, snapshot_dirty) = STORE.with(|s| {
        let Ok(mut g) = s.try_borrow_mut() else {
            return (false, false);
        };

        let existing_idx = g
            .icons
            .iter()
            .position(|it| it.hwnd == parsed.hwnd && it.uid == parsed.uid)
            .or_else(|| {
                if has_guid {
                    g.icons
                        .iter()
                        .position(|it| it.has_guid && it.guid == parsed.guid)
                } else {
                    None
                }
            });

        if dw_message == NIM_DELETE.0 {
            if let Some(idx) = existing_idx {
                g.icons.remove(idx);
                return (true, true);
            }
            return (false, false);
        }

        if dw_message == NIM_SETVERSION.0 {
            if let Some(idx) = existing_idx {
                if parsed.has_version_field {
                    g.icons[idx].version = parsed.version;
                }
                return (true, false);
            }
            return (false, false);
        }

        if dw_message == NIM_ADD.0 || dw_message == NIM_MODIFY.0 {
            if let Some(idx) = existing_idx {
                let item = &mut g.icons[idx];
                item.hwnd = parsed.hwnd;
                item.uid = parsed.uid;
                if has_guid {
                    item.guid = parsed.guid;
                    item.has_guid = true;
                }
                if let Some(exe) = queried_exe_path {
                    item.exe_path = Some(exe);
                }
                if (parsed.flags & NIF_MESSAGE.0) != 0 {
                    item.callback_msg = parsed.callback_msg;
                }
                let tip_updated = (parsed.flags & NIF_TIP.0) != 0 && !parsed.tooltip.is_empty();
                let had_synthetic_tip = !tip_updated && item.app_id.starts_with("uid:");
                if tip_updated {
                    item.tooltip = parsed.tooltip;
                }
                let tip_for_derive = if had_synthetic_tip {
                    ""
                } else {
                    item.tooltip.as_str()
                };
                item.display_name = derive_display_name(tip_for_derive, item.exe_path.as_deref());
                item.app_id = derive_app_id(
                    item.has_guid,
                    &item.guid,
                    item.exe_path.as_deref(),
                    item.uid,
                    tip_for_derive,
                );
                if had_synthetic_tip {
                    item.tooltip = item.display_name.clone();
                }
                if (parsed.flags & NIF_STATE.0) != 0 && (parsed.state_mask & NIS_HIDDEN.0) != 0 {
                    item.hidden = (parsed.state & NIS_HIDDEN.0) != 0;
                }
                if let Some(pm) = extracted_pixmap {
                    item.icon = pm;
                }
                return (true, true);
            } else {
                let raw_tip = if (parsed.flags & NIF_TIP.0) != 0 && !parsed.tooltip.is_empty() {
                    Some(parsed.tooltip)
                } else {
                    None
                };
                let tip_ref = raw_tip.as_deref().unwrap_or("");
                let display_name = derive_display_name(tip_ref, queried_exe_path.as_deref());
                let app_id = derive_app_id(
                    has_guid,
                    &parsed.guid,
                    queried_exe_path.as_deref(),
                    parsed.uid,
                    tip_ref,
                );
                let tooltip = raw_tip.unwrap_or_else(|| display_name.clone());
                let icon = extracted_pixmap
                    .unwrap_or_else(|| exe_icon_for_path(queried_exe_path.as_deref(), &tooltip));
                let hidden = (parsed.flags & NIF_STATE.0) != 0
                    && (parsed.state_mask & NIS_HIDDEN.0) != 0
                    && (parsed.state & NIS_HIDDEN.0) != 0;
                let callback_msg = if (parsed.flags & NIF_MESSAGE.0) != 0 {
                    parsed.callback_msg
                } else {
                    0
                };
                let key = NEXT_ICON_KEY.fetch_add(1, Ordering::Relaxed);
                g.icons.push(TrayAppIcon {
                    key,
                    hwnd: parsed.hwnd,
                    uid: parsed.uid,
                    guid: parsed.guid,
                    has_guid,
                    callback_msg,
                    version: 0,
                    tooltip,
                    app_id,
                    exe_path: queried_exe_path,
                    display_name,
                    hidden,
                    icon,
                });
                return (true, true);
            }
        }

        (false, false)
    });

    if snapshot_dirty {
        schedule_snapshot_write();
    }
    if changed {
        notify_updated();
    }
    true
}

fn handle_get_rect_copydata(bytes: &[u8]) -> Option<LRESULT> {
    if bytes.len() < 8 {
        return None;
    }
    let magic = read_u32(bytes, 0)?;
    if magic != SHELLTRAYDATA_MAGIC {
        return None;
    }
    let sub_msg = read_u32(bytes, 4)?;
    if sub_msg != 1 && sub_msg != 2 {
        return None;
    }

    let now = unsafe { GetTickCount64() };
    let rect = STORE.with(|s| {
        let Ok(g) = s.try_borrow() else {
            return None;
        };
        if is_non_empty_rect(g.last_icon_rect) && now.saturating_sub(g.last_icon_rect_ms) < 10_000 {
            Some(g.last_icon_rect)
        } else if is_non_empty_rect(g.anchor_rect) {
            Some(g.anchor_rect)
        } else {
            None
        }
    })?;

    if sub_msg == 1 {
        Some(LRESULT(pack_u16(rect.left, rect.top) as isize))
    } else {
        Some(LRESULT(pack_u16(rect.right, rect.bottom) as isize))
    }
}

fn hicon_to_pixmap(hicon: windows::Win32::UI::WindowsAndMessaging::HICON) -> Option<Pixmap> {
    if hicon.is_invalid() {
        return None;
    }
    unsafe {
        let mut info = ICONINFO::default();
        if GetIconInfo(hicon, &mut info).is_err() {
            return None;
        }

        let res = if !info.hbmColor.is_invalid() {
            extract_color_icon_pixmap(info.hbmColor, info.hbmMask)
        } else if !info.hbmMask.is_invalid() {
            extract_mono_icon_pixmap(info.hbmMask)
        } else {
            None
        };

        if !info.hbmColor.is_invalid() {
            let _ = DeleteObject(info.hbmColor);
        }
        if !info.hbmMask.is_invalid() {
            let _ = DeleteObject(info.hbmMask);
        }

        res
    }
}

unsafe fn extract_color_icon_pixmap(hbm_color: HBITMAP, hbm_mask: HBITMAP) -> Option<Pixmap> {
    let mut bmp = BITMAP::default();
    let got = GetObjectW(
        hbm_color,
        std::mem::size_of::<BITMAP>() as i32,
        Some(&mut bmp as *mut BITMAP as *mut c_void),
    );
    if got == 0 || bmp.bmWidth <= 0 || bmp.bmHeight <= 0 || bmp.bmWidth > 512 || bmp.bmHeight > 512 {
        return None;
    }

    let w = bmp.bmWidth as u32;
    let h = bmp.bmHeight as u32;
    let mut bmi = BITMAPINFO::default();
    bmi.bmiHeader = BITMAPINFOHEADER {
        biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
        biWidth: w as i32,
        biHeight: -(h as i32),
        biPlanes: 1,
        biBitCount: 32,
        biCompression: BI_RGB.0,
        ..Default::default()
    };

    let mut color_buf = vec![0u8; (w * h * 4) as usize];
    let hdc = GetDC(None);
    let lines = GetDIBits(
        hdc,
        hbm_color,
        0,
        h,
        Some(color_buf.as_mut_ptr() as *mut c_void),
        &mut bmi,
        DIB_RGB_COLORS,
    );

    let mut any_alpha = false;
    for px in color_buf.chunks_exact(4) {
        if px[3] != 0 {
            any_alpha = true;
            break;
        }
    }

    let mut mask_buf = Vec::new();
    if !any_alpha && !hbm_mask.is_invalid() {
        mask_buf.resize((w * h * 4) as usize, 0);
        let mask_lines = GetDIBits(
            hdc,
            hbm_mask,
            0,
            h,
            Some(mask_buf.as_mut_ptr() as *mut c_void),
            &mut bmi,
            DIB_RGB_COLORS,
        );
        if mask_lines == 0 {
            mask_buf.clear();
        }
    }
    ReleaseDC(None, hdc);

    if lines == 0 {
        return None;
    }

    let mut pixmap = Pixmap::new(w, h)?;
    let dst = pixmap.data_mut();
    if any_alpha {
        for (src, out) in color_buf.chunks_exact(4).zip(dst.chunks_exact_mut(4)) {
            let a = src[3] as u32;
            out[0] = ((src[2] as u32 * a + 127) / 255) as u8;
            out[1] = ((src[1] as u32 * a + 127) / 255) as u8;
            out[2] = ((src[0] as u32 * a + 127) / 255) as u8;
            out[3] = src[3];
        }
    } else if !mask_buf.is_empty() {
        for ((src, m), out) in color_buf
            .chunks_exact(4)
            .zip(mask_buf.chunks_exact(4))
            .zip(dst.chunks_exact_mut(4))
        {
            if m[0] == 0 && m[1] == 0 && m[2] == 0 {
                out[0] = src[2];
                out[1] = src[1];
                out[2] = src[0];
                out[3] = 255;
            } else if src[0] != 0 || src[1] != 0 || src[2] != 0 {
                // Preserve XOR-mask pixel color as opaque instead of discarding
                out[0] = src[2];
                out[1] = src[1];
                out[2] = src[0];
                out[3] = 255;
            } else {
                out[0] = 0;
                out[1] = 0;
                out[2] = 0;
                out[3] = 0;
            }
        }
    } else {
        for (src, out) in color_buf.chunks_exact(4).zip(dst.chunks_exact_mut(4)) {
            out[0] = src[2];
            out[1] = src[1];
            out[2] = src[0];
            out[3] = 255;
        }
    }

    Some(pixmap)
}

unsafe fn extract_mono_icon_pixmap(hbm_mask: HBITMAP) -> Option<Pixmap> {
    let mut bmp = BITMAP::default();
    let got = GetObjectW(
        hbm_mask,
        std::mem::size_of::<BITMAP>() as i32,
        Some(&mut bmp as *mut BITMAP as *mut c_void),
    );
    if got == 0 || bmp.bmWidth <= 0 || bmp.bmHeight < 2 || bmp.bmWidth > 512 || bmp.bmHeight > 1024
    {
        return None;
    }

    let w = bmp.bmWidth as u32;
    let total_h = bmp.bmHeight as u32;
    let h = total_h / 2;
    if h == 0 {
        return None;
    }

    let mut bmi = BITMAPINFO::default();
    bmi.bmiHeader = BITMAPINFOHEADER {
        biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
        biWidth: w as i32,
        biHeight: -(total_h as i32),
        biPlanes: 1,
        biBitCount: 32,
        biCompression: BI_RGB.0,
        ..Default::default()
    };

    let mut buf = vec![0u8; (w * total_h * 4) as usize];
    let hdc = GetDC(None);
    let lines = GetDIBits(
        hdc,
        hbm_mask,
        0,
        total_h,
        Some(buf.as_mut_ptr() as *mut c_void),
        &mut bmi,
        DIB_RGB_COLORS,
    );
    ReleaseDC(None, hdc);
    if lines == 0 {
        return None;
    }

    let half_bytes = (w * h * 4) as usize;
    let and_plane = &buf[..half_bytes];
    let xor_plane = &buf[half_bytes..half_bytes * 2];

    let mut pixmap = Pixmap::new(w, h)?;
    let dst = pixmap.data_mut();
    for ((and_px, xor_px), out) in and_plane
        .chunks_exact(4)
        .zip(xor_plane.chunks_exact(4))
        .zip(dst.chunks_exact_mut(4))
    {
        let and_white = and_px[0] != 0 || and_px[1] != 0 || and_px[2] != 0;
        let xor_white = xor_px[0] != 0 || xor_px[1] != 0 || xor_px[2] != 0;
        match (and_white, xor_white) {
            (false, false) => {
                out[0] = 0;
                out[1] = 0;
                out[2] = 0;
                out[3] = 255;
            }
            (false, true) => {
                out[0] = 255;
                out[1] = 255;
                out[2] = 255;
                out[3] = 255;
            }
            (true, false) => {
                out[0] = 0;
                out[1] = 0;
                out[2] = 0;
                out[3] = 0;
            }
            (true, true) => {
                // Invert pixel: render as crisp white fallback
                out[0] = 255;
                out[1] = 255;
                out[2] = 255;
                out[3] = 255;
            }
        }
    }

    Some(pixmap)
}

unsafe extern "system" fn notify_child_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

unsafe extern "system" fn systray_proxy_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_TIMER && wparam.0 == TIMER_SNAPSHOT_DEBOUNCE {
        let _ = KillTimer(hwnd, TIMER_SNAPSHOT_DEBOUNCE);
        flush_runtime_tray_snapshot();
        return LRESULT(0);
    }

    if msg == WM_COPYDATA && lparam.0 != 0 {
        let cds = &*(lparam.0 as *const COPYDATASTRUCT);
        if cds.dwData == 1 {
            if !cds.lpData.is_null() && cds.cbData >= 32 {
                let bytes = std::slice::from_raw_parts(cds.lpData as *const u8, cds.cbData as usize);
                handle_notify_icon_copydata(bytes);
            }
            let _ = forward_to_explorer(hwnd, msg, wparam, lparam);
            return LRESULT(1);
        } else if cds.dwData == 3 {
            if !cds.lpData.is_null() && cds.cbData >= 8 {
                let bytes = std::slice::from_raw_parts(cds.lpData as *const u8, cds.cbData as usize);
                if let Some(res) = handle_get_rect_copydata(bytes) {
                    return res;
                }
            }
            return forward_to_explorer(hwnd, msg, wparam, lparam).unwrap_or(LRESULT(0));
        } else {
            return forward_to_explorer(hwnd, msg, wparam, lparam).unwrap_or(LRESULT(0));
        }
    }

    if msg == WM_COMMAND || (msg >= WM_USER && msg < WM_APP_LIMIT) {
        if let Some(res) = forward_to_explorer(hwnd, msg, wparam, lparam) {
            return res;
        }
    }

    DefWindowProcW(hwnd, msg, wparam, lparam)
}

fn is_generic_host_exe(path: &str) -> bool {
    let Some(name) = Path::new(path).file_name().and_then(|s| s.to_str()) else {
        return true;
    };
    matches!(
        name.to_ascii_lowercase().as_str(),
        "explorer.exe"
            | "rundll32.exe"
            | "svchost.exe"
            | "dllhost.exe"
            | "sihost.exe"
            | "shellexperiencehost.exe"
            | "startmenuexperiencehost.exe"
            | "applicationframehost.exe"
            | "conhost.exe"
            | "cmd.exe"
            | "powershell.exe"
            | "pwsh.exe"
            | "wscript.exe"
            | "cscript.exe"
            | "mshta.exe"
            | "javaw.exe"
            | "java.exe"
            | "python.exe"
            | "pythonw.exe"
    )
}

fn crop_visible_square(pm: &Pixmap) -> Option<Pixmap> {
    let w = pm.width();
    let h = pm.height();
    if w == 0 || h == 0 {
        return None;
    }
    let data = pm.data();
    let mut min_x = w;
    let mut min_y = h;
    let mut max_x = 0u32;
    let mut max_y = 0u32;
    let mut found = false;

    for y in 0..h {
        for x in 0..w {
            let a = data[((y * w + x) * 4 + 3) as usize];
            if a >= 24 {
                found = true;
                min_x = min_x.min(x);
                min_y = min_y.min(y);
                max_x = max_x.max(x);
                max_y = max_y.max(y);
            }
        }
    }
    if !found {
        return None;
    }

    let bw = max_x - min_x + 1;
    let bh = max_y - min_y + 1;
    let side = bw.max(bh).max(1);
    let ox = ((side - bw) / 2) as i32;
    let oy = ((side - bh) / 2) as i32;

    let mut out = Pixmap::new(side, side)?;
    let out_data = out.data_mut();

    for sy in min_y..=max_y {
        let dy = (sy - min_y) as i32 + oy;
        for sx in min_x..=max_x {
            let dx = (sx - min_x) as i32 + ox;
            if dx >= 0 && dy >= 0 && (dx as u32) < side && (dy as u32) < side {
                let si = ((sy * w + sx) * 4) as usize;
                let di = (((dy as u32) * side + (dx as u32)) * 4) as usize;
                out_data[di..di + 4].copy_from_slice(&data[si..si + 4]);
            }
        }
    }
    Some(out)
}

fn resample_pixmap_box(src: &Pixmap, dst_w: u32, dst_h: u32) -> Option<Pixmap> {
    let sw = src.width();
    let sh = src.height();
    if sw == 0 || sh == 0 || dst_w == 0 || dst_h == 0 {
        return None;
    }
    if sw >= dst_w && sh >= dst_h {
        return icons::downsample_pixmap_area(src, dst_w, dst_h);
    }
    // Bilinear resample for tiny cropped icons (< 16px)
    let mut dst = Pixmap::new(dst_w, dst_h)?;
    let sdata = src.data();
    let ddata = dst.data_mut();
    for dy in 0..dst_h {
        let fy = ((dy as f32 + 0.5) * sh as f32 / dst_h as f32 - 0.5).clamp(0.0, (sh - 1) as f32);
        let y0 = fy.floor() as u32;
        let y1 = (y0 + 1).min(sh - 1);
        let wy1 = fy - y0 as f32;
        let wy0 = 1.0 - wy1;
        for dx in 0..dst_w {
            let fx =
                ((dx as f32 + 0.5) * sw as f32 / dst_w as f32 - 0.5).clamp(0.0, (sw - 1) as f32);
            let x0 = fx.floor() as u32;
            let x1 = (x0 + 1).min(sw - 1);
            let wx1 = fx - x0 as f32;
            let wx0 = 1.0 - wx1;

            let idx00 = ((y0 * sw + x0) * 4) as usize;
            let idx10 = ((y0 * sw + x1) * 4) as usize;
            let idx01 = ((y1 * sw + x0) * 4) as usize;
            let idx11 = ((y1 * sw + x1) * 4) as usize;
            let w00 = wx0 * wy0;
            let w10 = wx1 * wy0;
            let w01 = wx0 * wy1;
            let w11 = wx1 * wy1;

            let o = ((dy * dst_w + dx) * 4) as usize;
            let a = (sdata[idx00 + 3] as f32 * w00
                + sdata[idx10 + 3] as f32 * w10
                + sdata[idx01 + 3] as f32 * w01
                + sdata[idx11 + 3] as f32 * w11)
                .round()
                .clamp(0.0, 255.0) as u8;
            let a_f = a as f32;
            for c in 0..3 {
                let v = sdata[idx00 + c] as f32 * w00
                    + sdata[idx10 + c] as f32 * w10
                    + sdata[idx01 + c] as f32 * w01
                    + sdata[idx11 + c] as f32 * w11;
                ddata[o + c] = v.round().clamp(0.0, a_f) as u8;
            }
            ddata[o + 3] = a;
        }
    }
    Some(dst)
}

fn should_upgrade_to_hires(tray: &Pixmap, exe: &Pixmap) -> bool {
    let Some(tc) = crop_visible_square(tray) else {
        return false;
    };
    let Some(ec) = crop_visible_square(exe) else {
        return false;
    };
    let Some(t16) = resample_pixmap_box(&tc, 16, 16) else {
        return false;
    };
    let Some(e16) = resample_pixmap_box(&ec, 16, 16) else {
        return false;
    };

    let td = t16.data();
    let ed = e16.data();
    let mut soft_inter = 0.0_f32;
    let mut soft_union = 0.0_f32;
    let mut overlap_w = 0.0_f32;
    let mut color_diff_sum = 0.0_f32;
    let mut high_diff_w = 0.0_f32;

    for (tp, ep) in td.chunks_exact(4).zip(ed.chunks_exact(4)) {
        let a1 = tp[3] as f32 / 255.0;
        let a2 = ep[3] as f32 / 255.0;
        soft_inter += a1.min(a2);
        soft_union += a1.max(a2);

        if tp[3] >= 64 && ep[3] >= 64 {
            let r1 = (tp[0] as f32 / a1).min(255.0);
            let g1 = (tp[1] as f32 / a1).min(255.0);
            let b1 = (tp[2] as f32 / a1).min(255.0);
            let r2 = (ep[0] as f32 / a2).min(255.0);
            let g2 = (ep[1] as f32 / a2).min(255.0);
            let b2 = (ep[2] as f32 / a2).min(255.0);

            let d = ((r1 - r2).abs() + (g1 - g2).abs() + (b1 - b2).abs()) / (3.0 * 255.0);
            let w = a1.min(a2);
            overlap_w += w;
            color_diff_sum += d * w;
            if d > 0.36 {
                high_diff_w += w;
            }
        }
    }

    if soft_union < 4.0 || (soft_inter / soft_union) < 0.62 {
        return false;
    }
    if overlap_w < 4.0 {
        return false;
    }
    let mean_diff = color_diff_sum / overlap_w;
    let badge_frac = high_diff_w / overlap_w;
    mean_diff <= 0.18 && badge_frac <= 0.06
}

fn upgrade_tray_icon_if_matching(tray_pm: Pixmap, exe_path: Option<&str>) -> Pixmap {
    if tray_pm.width() >= 32 && tray_pm.height() >= 32 {
        return tray_pm;
    }
    let Some(exe_path) = exe_path else {
        return tray_pm;
    };
    if is_generic_host_exe(exe_path) {
        return tray_pm;
    }
    let Some(exe_pm) = icons::get_exe_icon_opt(exe_path) else {
        return tray_pm;
    };
    if exe_pm.width() > tray_pm.width()
        && exe_pm.height() > tray_pm.height()
        && should_upgrade_to_hires(&tray_pm, &exe_pm)
    {
        exe_pm
    } else {
        tray_pm
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fill_circle_icon(size: u32, margin: u32, r: u8, g: u8, b: u8) -> Pixmap {
        let mut pm = Pixmap::new(size, size).unwrap();
        let cx = size as f32 * 0.5;
        let cy = size as f32 * 0.5;
        let rad = (size as f32 * 0.5 - margin as f32).max(1.0);
        for y in 0..size {
            for x in 0..size {
                let dx = x as f32 + 0.5 - cx;
                let dy = y as f32 + 0.5 - cy;
                if dx * dx + dy * dy <= rad * rad {
                    let o = ((y * size + x) * 4) as usize;
                    pm.data_mut()[o] = r;
                    pm.data_mut()[o + 1] = g;
                    pm.data_mut()[o + 2] = b;
                    pm.data_mut()[o + 3] = 255;
                }
            }
        }
        pm
    }

    #[test]
    fn generic_host_exe_filtering() {
        assert!(is_generic_host_exe(r"C:\Windows\explorer.exe"));
        assert!(is_generic_host_exe(r"C:\Windows\System32\svchost.exe"));
        assert!(is_generic_host_exe("RUNDLL32.EXE"));
        assert!(!is_generic_host_exe(r"C:\Program Files\PowerToys\PowerToys.exe"));
        assert!(!is_generic_host_exe(r"C:\Tools\GHelper.exe"));
    }

    #[test]
    fn upgrade_accepts_matching_tight_vs_padded() {
        let tray = fill_circle_icon(16, 0, 30, 130, 240);
        let exe = fill_circle_icon(128, 16, 30, 130, 240);
        assert!(should_upgrade_to_hires(&tray, &exe));
    }

    #[test]
    fn upgrade_rejects_badged_or_mismatched_icons() {
        let mut tray_badged = fill_circle_icon(16, 0, 30, 130, 240);
        // Add bright red notification badge in corner (6x6)
        for y in 0..6u32 {
            for x in 10..16u32 {
                let o = ((y * 16 + x) * 4) as usize;
                tray_badged.data_mut()[o] = 240;
                tray_badged.data_mut()[o + 1] = 20;
                tray_badged.data_mut()[o + 2] = 20;
                tray_badged.data_mut()[o + 3] = 255;
            }
        }
        let exe = fill_circle_icon(128, 16, 30, 130, 240);
        assert!(!should_upgrade_to_hires(&tray_badged, &exe));

        // Monochrome tray vs colorful exe
        let mono_tray = fill_circle_icon(16, 0, 250, 250, 250);
        assert!(!should_upgrade_to_hires(&mono_tray, &exe));

        // Completely different shape (thin bar vs circle)
        let mut bar_tray = Pixmap::new(16, 16).unwrap();
        for y in 6..10u32 {
            for x in 0..16u32 {
                let o = ((y * 16 + x) * 4) as usize;
                bar_tray.data_mut()[o] = 30;
                bar_tray.data_mut()[o + 1] = 130;
                bar_tray.data_mut()[o + 2] = 240;
                bar_tray.data_mut()[o + 3] = 255;
            }
        }
        assert!(!should_upgrade_to_hires(&bar_tray, &exe));
    }

    #[test]
    fn derive_app_id_precedence_and_normalization() {
        let guid = [
            0x01, 0x23, 0x45, 0x67, 0x89, 0xAB, 0xCD, 0xEF, 0xFE, 0xDC, 0xBA, 0x98, 0x76, 0x54,
            0x32, 0x10,
        ];
        assert_eq!(
            derive_app_id(true, &guid, Some(r"C:\Apps\Discord.exe"), 7, "Discord"),
            "guid:0123456789abcdeffedcba9876543210"
        );

        let zero_guid = [0u8; 16];
        assert_eq!(
            derive_app_id(true, &zero_guid, Some(r"C:\Apps\Discord.EXE"), 42, "Discord"),
            "exe:discord.exe:42"
        );

        assert_eq!(
            derive_app_id(false, &zero_guid, None, 9, "\n  My Tray Tool\nExtra Line  "),
            "tip:my tray tool"
        );

        assert_eq!(derive_app_id(false, &zero_guid, None, 13, "   \n  "), "uid:13");
    }

    #[test]
    fn derive_display_name_fallbacks_and_truncation() {
        assert_eq!(
            derive_display_name("\n  Spotify Premium\nNow Playing  ", Some(r"C:\Apps\spotify.exe")),
            "Spotify Premium"
        );

        assert_eq!(
            derive_display_name("---", Some(r"C:\Apps\my_cool-app.exe")),
            "My Cool App"
        );
        assert_eq!(
            derive_display_name("", Some(r"C:\Apps\discord.exe")),
            "Discord"
        );

        assert_eq!(derive_display_name("   ", None), "Tray App");

        let long_tip = "A".repeat(80);
        let truncated = derive_display_name(&long_tip, None);
        assert_eq!(truncated.chars().count(), MAX_DISPLAY_NAME_CHARS);
        assert!(truncated.ends_with('…'));
    }

    #[test]
    fn runtime_tray_entry_serde_camel_case_round_trip() {
        let entry = RuntimeTrayEntry {
            app_id: "exe:discord.exe:1".to_string(),
            display_name: "Discord".to_string(),
            tooltip: "Discord - Voice Connected".to_string(),
            exe_path: Some(r"C:\Apps\Discord.exe".to_string()),
            icon_cache_path: Some(r"C:\Users\u\AppData\Roaming\Canopy\tray_cache\abc.png".to_string()),
        };

        let json = serde_json::to_string(&entry).expect("serialize RuntimeTrayEntry");
        assert!(json.contains("\"appId\""));
        assert!(json.contains("\"displayName\""));
        assert!(json.contains("\"exePath\""));
        assert!(json.contains("\"iconCachePath\""));

        let decoded: RuntimeTrayEntry =
            serde_json::from_str(&json).expect("deserialize RuntimeTrayEntry");
        assert_eq!(decoded, entry);
    }
}
