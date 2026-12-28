use crate::msg::{
    TIMER_FULLSCREEN_SYNC, TIMER_TASKBAR_RESHOW, TIMER_TRACKER_COALESCE, WM_APP_FOREGROUND_CHANGED,
};
use crate::taskbar;
use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::{Mutex, OnceLock};
use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::{BOOL, ERROR_SUCCESS, HWND, LPARAM, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DwmGetWindowAttribute, DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS,
};
use windows::Win32::Storage::FileSystem::{
    GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW,
};
use windows::Win32::Storage::Packaging::Appx::GetApplicationUserModelId;
use windows::Win32::System::Com::StructuredStorage::PropVariantToStringAlloc;
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::Threading::{
    GetCurrentProcessId, OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK};
use windows::Win32::UI::Shell::PropertiesSystem::{
    IPropertyStore, SHGetPropertyStoreForWindow,
};
use windows::Win32::UI::Shell::{
    IShellItem, SHCreateItemFromParsingName, SHQueryUserNotificationState,
    QUNS_RUNNING_D3D_FULL_SCREEN, SIGDN_NORMALDISPLAY,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetClassNameW, GetForegroundWindow, GetWindow, GetWindowLongW, GetWindowRect,
    GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId, IsIconic, IsWindowVisible,
    PostMessageW, SetTimer, CHILDID_SELF, EVENT_OBJECT_CLOAKED, EVENT_OBJECT_CREATE,
    EVENT_OBJECT_HIDE, EVENT_OBJECT_LOCATIONCHANGE, EVENT_OBJECT_NAMECHANGE, EVENT_OBJECT_SHOW,
    EVENT_OBJECT_UNCLOAKED, EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_MINIMIZEEND,
    EVENT_SYSTEM_MINIMIZESTART, GWL_EXSTYLE, GW_OWNER, OBJID_WINDOW, WINEVENT_OUTOFCONTEXT,
    WS_EX_APPWINDOW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TRANSPARENT,
};
use windows::Win32::UI::Shell::PropertiesSystem::PROPERTYKEY;

// PKEY_AppUserModel_RelaunchCommand: {9F4C2855-9F79-4B39-A8D0-E1D42DE1D5F3}, pid 2
const PKEY_APPUSERMODEL_RELAUNCH_COMMAND: PROPERTYKEY = PROPERTYKEY {
    fmtid: windows::core::GUID::from_u128(0x9f4c2855_9f79_4b39_a8d0_e1d42de1d5f3),
    pid: 2,
};
// PKEY_AppUserModel_RelaunchIconResource: {9F4C2855-9F79-4B39-A8D0-E1D42DE1D5F3}, pid 3
const PKEY_APPUSERMODEL_RELAUNCH_ICON: PROPERTYKEY = PROPERTYKEY {
    fmtid: windows::core::GUID::from_u128(0x9f4c2855_9f79_4b39_a8d0_e1d42de1d5f3),
    pid: 3,
};
// PKEY_AppUserModel_RelaunchDisplayNameResource: {9F4C2855-9F79-4B39-A8D0-E1D42DE1D5F3}, pid 4
const PKEY_APPUSERMODEL_RELAUNCH_DISPLAY_NAME: PROPERTYKEY = PROPERTYKEY {
    fmtid: windows::core::GUID::from_u128(0x9f4c2855_9f79_4b39_a8d0_e1d42de1d5f3),
    pid: 4,
};
// PKEY_AppUserModel_ID: {9F4C2855-9F79-4B39-A8D0-E1D42DE1D5F3}, pid 5
const PKEY_APPUSERMODEL_ID: PROPERTYKEY = PROPERTYKEY {
    fmtid: windows::core::GUID::from_u128(0x9f4c2855_9f79_4b39_a8d0_e1d42de1d5f3),
    pid: 5,
};

#[derive(Debug, Clone)]
pub struct AppGroup {
    pub key: String,
    pub aumid: Option<String>,
    pub exe: String,
    pub name: String,
    pub windows: Vec<HWND>,
    pub relaunch_command: Option<String>,
    pub relaunch_display_name: Option<String>,
    pub relaunch_icon: Option<String>,
}

#[derive(Clone)]
struct StoredAppGroup {
    key: String,
    aumid: Option<String>,
    exe: String,
    name: String,
    windows: Vec<isize>,
    relaunch_command: Option<String>,
    relaunch_display_name: Option<String>,
    relaunch_icon: Option<String>,
}

static FG_FULLSCREEN: AtomicBool = AtomicBool::new(false);
static CORE_HWND: AtomicIsize = AtomicIsize::new(0);
static OUR_PID: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

static APPS_SNAPSHOT: OnceLock<Mutex<Vec<StoredAppGroup>>> = OnceLock::new();
static NAME_CACHE: OnceLock<Mutex<HashMap<String, String>>> = OnceLock::new();

thread_local! {
    static HOOKS: RefCell<Vec<HWINEVENTHOOK>> = const { RefCell::new(Vec::new()) };
}

fn snapshot_lock() -> &'static Mutex<Vec<StoredAppGroup>> {
    APPS_SNAPSHOT.get_or_init(|| Mutex::new(Vec::new()))
}

fn name_cache_lock() -> &'static Mutex<HashMap<String, String>> {
    NAME_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

pub fn is_foreground_fullscreen() -> bool {
    FG_FULLSCREEN.load(Ordering::Acquire)
}

pub fn update_fullscreen_state() {
    unsafe {
        let is_fs = match SHQueryUserNotificationState() {
            Ok(state) => state == QUNS_RUNNING_D3D_FULL_SCREEN,
            Err(_) => false,
        };
        FG_FULLSCREEN.store(is_fs, Ordering::Release);
    }
}

pub fn rect_covers_monitor(win_rc: RECT, mon_rc: RECT) -> bool {
    const TOLERANCE: i32 = 1;
    win_rc.left <= mon_rc.left + TOLERANCE
        && win_rc.top <= mon_rc.top + TOLERANCE
        && win_rc.right >= mon_rc.right - TOLERANCE
        && win_rc.bottom >= mon_rc.bottom - TOLERANCE
}

pub fn is_primary_monitor_fullscreen() -> bool {
    unsafe {
        let fg = GetForegroundWindow();
        if fg.is_invalid() || !IsWindowVisible(fg).as_bool() || IsIconic(fg).as_bool() {
            return false;
        }

        let mut pid: u32 = 0;
        GetWindowThreadProcessId(fg, Some(&mut pid));
        if pid == 0 || pid == OUR_PID.load(Ordering::Acquire) {
            return false;
        }

        let ex_style = GetWindowLongW(fg, GWL_EXSTYLE) as u32;
        if (ex_style & (WS_EX_TOOLWINDOW.0 | WS_EX_TRANSPARENT.0)) != 0 {
            return false;
        }

        let cls = get_class_name(fg);
        if matches!(
            cls.as_str(),
            "Progman"
                | "WorkerW"
                | "Shell_TrayWnd"
                | "Shell_SecondaryTrayWnd"
                | "Windows.UI.Core.CoreWindow"
        ) {
            return false;
        }

        if taskbar::is_start_or_search_foreground() {
            return false;
        }

        let mut cloaked: u32 = 0;
        if DwmGetWindowAttribute(
            fg,
            DWMWA_CLOAKED,
            &mut cloaked as *mut u32 as *mut core::ffi::c_void,
            std::mem::size_of::<u32>() as u32,
        )
        .is_ok()
            && cloaked != 0
        {
            return false;
        }

        let mut win_rc = RECT::default();
        let got_dwm = DwmGetWindowAttribute(
            fg,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            &mut win_rc as *mut RECT as *mut core::ffi::c_void,
            std::mem::size_of::<RECT>() as u32,
        )
        .is_ok();
        if !got_dwm && GetWindowRect(fg, &mut win_rc).is_err() {
            return false;
        }

        let (mon_left, mon_top, mon_w, mon_h, _) = crate::gfx::layered::primary_monitor_info();
        let mon_rc = RECT {
            left: mon_left,
            top: mon_top,
            right: mon_left + mon_w,
            bottom: mon_top + mon_h,
        };
        rect_covers_monitor(win_rc, mon_rc)
    }
}

pub fn schedule_fullscreen_sync(delay_ms: u32) {
    let core_raw = CORE_HWND.load(Ordering::Acquire);
    if core_raw != 0 {
        unsafe {
            let _ = SetTimer(
                HWND(core_raw as *mut core::ffi::c_void),
                TIMER_FULLSCREEN_SYNC,
                delay_ms,
                None,
            );
        }
    }
}

pub fn install_hooks(core_hwnd: HWND) {
    CORE_HWND.store(core_hwnd.0 as isize, Ordering::SeqCst);
    OUR_PID.store(unsafe { GetCurrentProcessId() }, Ordering::SeqCst);
    update_fullscreen_state();
    rebuild();

    let ranges = [
        (EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND),
        (EVENT_SYSTEM_MINIMIZESTART, EVENT_SYSTEM_MINIMIZEEND),
        (EVENT_OBJECT_CREATE, EVENT_OBJECT_HIDE),
        (EVENT_OBJECT_NAMECHANGE, EVENT_OBJECT_NAMECHANGE),
        (EVENT_OBJECT_LOCATIONCHANGE, EVENT_OBJECT_LOCATIONCHANGE),
        (EVENT_OBJECT_CLOAKED, EVENT_OBJECT_UNCLOAKED),
    ];

    HOOKS.with(|hooks| {
        let mut guard = hooks.borrow_mut();
        for (min_ev, max_ev) in ranges {
            let h = unsafe {
                SetWinEventHook(
                    min_ev,
                    max_ev,
                    None,
                    Some(win_event_proc),
                    0,
                    0,
                    WINEVENT_OUTOFCONTEXT,
                )
            };
            if !h.is_invalid() {
                guard.push(h);
            }
        }
    });
}

pub fn uninstall_hooks() {
    HOOKS.with(|hooks| {
        for h in hooks.borrow_mut().drain(..) {
            unsafe {
                let _ = UnhookWinEvent(h);
            }
        }
    });
}

unsafe extern "system" fn win_event_proc(
    _hook: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    id_object: i32,
    id_child: i32,
    _thread: u32,
    _time: u32,
) {
    if id_object != OBJID_WINDOW.0 || id_child != CHILDID_SELF as i32 {
        return;
    }

    let core_raw = CORE_HWND.load(Ordering::Acquire);
    if core_raw == 0 {
        return;
    }
    let core = HWND(core_raw as *mut core::ffi::c_void);

    if event == EVENT_OBJECT_SHOW && taskbar::is_hide_enabled() && taskbar::is_taskbar_hwnd(hwnd) {
        let _ = SetTimer(core, TIMER_TASKBAR_RESHOW, 250, None);
        return;
    }

    if event == EVENT_OBJECT_LOCATIONCHANGE {
        if hwnd == GetForegroundWindow() {
            let mut pid: u32 = 0;
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
            if pid != 0 && pid != OUR_PID.load(Ordering::Acquire) {
                let _ = SetTimer(core, TIMER_FULLSCREEN_SYNC, 80, None);
            }
        }
        return;
    }

    if event == EVENT_SYSTEM_FOREGROUND {
        update_fullscreen_state();
        let _ = PostMessageW(core, WM_APP_FOREGROUND_CHANGED, WPARAM(0), LPARAM(0));
    }

    let _ = SetTimer(core, TIMER_TRACKER_COALESCE, 50, None);
}

pub fn snapshot() -> Vec<AppGroup> {
    snapshot_lock()
        .lock()
        .map(|g| {
            g.iter()
                .map(|s| AppGroup {
                    key: s.key.clone(),
                    aumid: s.aumid.clone(),
                    exe: s.exe.clone(),
                    name: s.name.clone(),
                    windows: s
                        .windows
                        .iter()
                        .map(|&raw| HWND(raw as *mut core::ffi::c_void))
                        .collect(),
                    relaunch_command: s.relaunch_command.clone(),
                    relaunch_display_name: s.relaunch_display_name.clone(),
                    relaunch_icon: s.relaunch_icon.clone(),
                })
                .collect()
        })
        .unwrap_or_default()
}

pub fn rebuild() {
    let mut raw_windows: Vec<HWND> = Vec::new();
    unsafe {
        let _ = EnumWindows(
            Some(enum_windows_proc),
            LPARAM(&mut raw_windows as *mut Vec<HWND> as isize),
        );
    }

    let mut groups: Vec<StoredAppGroup> = Vec::new();
    let mut key_to_idx: HashMap<String, usize> = HashMap::new();

    for hwnd in raw_windows {
        let (prop_aumid, relaunch_command, relaunch_icon, relaunch_display_name) =
            get_window_app_model_props(hwnd);
        let aumid = prop_aumid.or_else(|| get_process_aumid(hwnd));
        let exe = get_window_exe(hwnd).unwrap_or_default();
        if aumid.is_none() && exe.is_empty() {
            continue;
        }
        let key = aumid
            .as_ref()
            .map(|a| format!("aumid:{}", a.to_ascii_lowercase()))
            .unwrap_or_else(|| format!("exe:{}", exe.to_ascii_lowercase()));

        if let Some(&idx) = key_to_idx.get(&key) {
            groups[idx].windows.push(hwnd.0 as isize);
            if groups[idx].relaunch_command.is_none() {
                groups[idx].relaunch_command = relaunch_command;
            }
            if groups[idx].relaunch_display_name.is_none() {
                groups[idx].relaunch_display_name = relaunch_display_name;
            }
            if groups[idx].relaunch_icon.is_none() {
                groups[idx].relaunch_icon = relaunch_icon;
            }
        } else {
            let name = resolve_display_name(&key, aumid.as_deref(), &exe);
            let idx = groups.len();
            key_to_idx.insert(key.clone(), idx);
            groups.push(StoredAppGroup {
                key,
                aumid,
                exe,
                name,
                windows: vec![hwnd.0 as isize],
                relaunch_command,
                relaunch_display_name,
                relaunch_icon,
            });
        }
    }

    if let Ok(mut guard) = snapshot_lock().lock() {
        *guard = groups;
    }
}

/// Returns the foreground app's display name for the menu bar.
pub fn foreground_app_name() -> String {
    unsafe {
        let fg = GetForegroundWindow();
        if fg.is_invalid() {
            return "Explorer".to_string();
        }
        let cls = get_class_name(fg);
        if cls == "Progman" || cls == "WorkerW" {
            return "Explorer".to_string();
        }
        let mut pid: u32 = 0;
        GetWindowThreadProcessId(fg, Some(&mut pid));
        if pid == OUR_PID.load(Ordering::Acquire) {
            return "Canopy".to_string();
        }

        let aumid = get_window_aumid(fg);
        let exe = get_window_exe(fg).unwrap_or_default();
        if aumid.is_none() && exe.is_empty() {
            return "Explorer".to_string();
        }
        let key = aumid
            .as_ref()
            .map(|a| format!("aumid:{}", a.to_ascii_lowercase()))
            .unwrap_or_else(|| format!("exe:{}", exe.to_ascii_lowercase()));
        resolve_display_name(&key, aumid.as_deref(), &exe)
    }
}

pub fn window_title(hwnd: HWND) -> String {
    unsafe {
        let len = GetWindowTextLengthW(hwnd);
        if len <= 0 {
            return String::new();
        }
        let mut buf = vec![0u16; (len as usize) + 1];
        let copied = GetWindowTextW(hwnd, &mut buf);
        String::from_utf16_lossy(&buf[..copied as usize])
    }
}

unsafe extern "system" fn enum_windows_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let list = &mut *(lparam.0 as *mut Vec<HWND>);
    if is_app_window(hwnd) {
        list.push(hwnd);
    }
    BOOL(1)
}

pub(crate) fn is_excluded_window_ex_style(ex_style: u32) -> bool {
    if (ex_style & (WS_EX_TOOLWINDOW.0 | WS_EX_NOACTIVATE.0)) != 0 {
        return true;
    }
    (ex_style & WS_EX_TRANSPARENT.0) != 0 && (ex_style & WS_EX_APPWINDOW.0) == 0
}

unsafe fn is_app_window(hwnd: HWND) -> bool {
    if !IsWindowVisible(hwnd).as_bool() {
        return false;
    }

    let mut pid: u32 = 0;
    GetWindowThreadProcessId(hwnd, Some(&mut pid));
    if pid == 0 || pid == OUR_PID.load(Ordering::Acquire) {
        return false;
    }

    let ex_style = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
    if is_excluded_window_ex_style(ex_style) {
        return false;
    }

    if (ex_style & WS_EX_APPWINDOW.0) == 0 {
        if let Ok(owner) = GetWindow(hwnd, GW_OWNER) {
            if !owner.is_invalid()
                && (IsWindowVisible(owner).as_bool() || IsIconic(owner).as_bool())
            {
                return false;
            }
        }
    }

    let mut cloaked: u32 = 0;
    if DwmGetWindowAttribute(
        hwnd,
        DWMWA_CLOAKED,
        &mut cloaked as *mut u32 as *mut core::ffi::c_void,
        std::mem::size_of::<u32>() as u32,
    )
    .is_ok()
        && cloaked != 0
    {
        return false;
    }

    if GetWindowTextLengthW(hwnd) <= 0 {
        return false;
    }

    let cls = get_class_name(hwnd);
    if matches!(
        cls.as_str(),
        "Progman"
            | "WorkerW"
            | "Shell_TrayWnd"
            | "Shell_SecondaryTrayWnd"
            | "Windows.UI.Core.CoreWindow"
    ) {
        return false;
    }

    true
}

unsafe fn get_class_name(hwnd: HWND) -> String {
    let mut buf = [0u16; 128];
    let len = GetClassNameW(hwnd, &mut buf);
    if len <= 0 {
        String::new()
    } else {
        String::from_utf16_lossy(&buf[..len as usize])
    }
}

fn get_window_aumid(hwnd: HWND) -> Option<String> {
    let (aumid, _, _, _) = get_window_app_model_props(hwnd);
    if aumid.is_some() {
        return aumid;
    }
    get_process_aumid(hwnd)
}

fn read_prop_string(store: &IPropertyStore, key: &PROPERTYKEY) -> Option<String> {
    unsafe {
        let pv = store.GetValue(key).ok()?;
        let pwstr = PropVariantToStringAlloc(&pv).ok()?;
        if pwstr.is_null() {
            return None;
        }
        let s = pwstr.to_string().ok();
        CoTaskMemFree(Some(pwstr.0 as *const core::ffi::c_void));
        s.filter(|v| !v.is_empty())
    }
}

fn get_window_app_model_props(
    hwnd: HWND,
) -> (
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
) {
    unsafe {
        let Ok(store) = SHGetPropertyStoreForWindow::<_, IPropertyStore>(hwnd) else {
            return (None, None, None, None);
        };
        (
            read_prop_string(&store, &PKEY_APPUSERMODEL_ID),
            read_prop_string(&store, &PKEY_APPUSERMODEL_RELAUNCH_COMMAND),
            read_prop_string(&store, &PKEY_APPUSERMODEL_RELAUNCH_ICON),
            read_prop_string(&store, &PKEY_APPUSERMODEL_RELAUNCH_DISPLAY_NAME),
        )
    }
}

fn get_process_aumid(hwnd: HWND) -> Option<String> {
    unsafe {
        let mut pid: u32 = 0;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == 0 {
            return None;
        }
        let proc_h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 256];
        let mut len = buf.len() as u32;
        let err = GetApplicationUserModelId(proc_h, &mut len, PWSTR(buf.as_mut_ptr()));
        let _ = windows::Win32::Foundation::CloseHandle(proc_h);
        if err == ERROR_SUCCESS && len > 1 {
            let slice = &buf[..(len as usize).min(buf.len())];
            let s = String::from_utf16_lossy(slice)
                .trim_end_matches('\0')
                .to_string();
            if !s.is_empty() {
                return Some(s);
            }
        }
        None
    }
}

fn get_window_exe(hwnd: HWND) -> Option<String> {
    unsafe {
        let mut pid: u32 = 0;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == 0 {
            return None;
        }
        let proc_h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(
            proc_h,
            PROCESS_NAME_WIN32,
            PWSTR(buf.as_mut_ptr()),
            &mut len,
        );
        let _ = windows::Win32::Foundation::CloseHandle(proc_h);
        if ok.is_ok() && len > 0 {
            Some(String::from_utf16_lossy(&buf[..len as usize]))
        } else {
            None
        }
    }
}

pub fn resolve_display_name(key: &str, aumid: Option<&str>, exe: &str) -> String {
    if let Ok(guard) = name_cache_lock().lock() {
        if let Some(cached) = guard.get(key) {
            return cached.clone();
        }
    }

    let name = aumid
        .and_then(apps_folder_display_name)
        .or_else(|| exe_file_description(exe))
        .unwrap_or_else(|| {
            Path::new(exe)
                .file_stem()
                .and_then(|s| s.to_str())
                .filter(|s| !s.is_empty())
                .unwrap_or("App")
                .to_string()
        });

    if let Ok(mut guard) = name_cache_lock().lock() {
        guard.insert(key.to_string(), name.clone());
    }
    name
}

fn apps_folder_display_name(aumid: &str) -> Option<String> {
    let parsing = format!(r"shell:AppsFolder\{aumid}");
    let wide: Vec<u16> = OsStr::new(&parsing).encode_wide().chain(Some(0)).collect();
    unsafe {
        let item: IShellItem = SHCreateItemFromParsingName(PCWSTR(wide.as_ptr()), None).ok()?;
        let pwstr = item.GetDisplayName(SIGDN_NORMALDISPLAY).ok()?;
        let s = pwstr.to_string().ok();
        CoTaskMemFree(Some(pwstr.0 as *const core::ffi::c_void));
        s.filter(|v| !v.is_empty())
    }
}

pub(crate) fn exe_file_description(exe: &str) -> Option<String> {
    if exe.is_empty() {
        return None;
    }
    let wide: Vec<u16> = OsStr::new(exe).encode_wide().chain(Some(0)).collect();
    unsafe {
        let mut handle: u32 = 0;
        let size = GetFileVersionInfoSizeW(PCWSTR(wide.as_ptr()), Some(&mut handle));
        if size == 0 {
            return None;
        }
        let mut data = vec![0u8; size as usize];
        if GetFileVersionInfoW(
            PCWSTR(wide.as_ptr()),
            handle,
            size,
            data.as_mut_ptr() as *mut core::ffi::c_void,
        )
        .is_err()
        {
            return None;
        }

        // Read Translation table
        #[repr(C)]
        #[derive(Clone, Copy)]
        struct LangCodePage {
            lang: u16,
            cp: u16,
        }
        let mut trans_ptr: *mut core::ffi::c_void = std::ptr::null_mut();
        let mut trans_len: u32 = 0;
        let trans_sub: Vec<u16> = OsStr::new(r"\VarFileInfo\Translation")
            .encode_wide()
            .chain(Some(0))
            .collect();
        let (lang, cp) = if VerQueryValueW(
            data.as_ptr() as *const core::ffi::c_void,
            PCWSTR(trans_sub.as_ptr()),
            &mut trans_ptr,
            &mut trans_len,
        )
        .as_bool()
            && trans_len as usize >= std::mem::size_of::<LangCodePage>()
            && !trans_ptr.is_null()
        {
            let lcp = *(trans_ptr as *const LangCodePage);
            (lcp.lang, lcp.cp)
        } else {
            (0x0409, 0x04B0)
        };

        let sub = format!(r"\StringFileInfo\{lang:04x}{cp:04x}\FileDescription");
        let sub_wide: Vec<u16> = OsStr::new(&sub).encode_wide().chain(Some(0)).collect();
        let mut val_ptr: *mut core::ffi::c_void = std::ptr::null_mut();
        let mut val_len: u32 = 0;
        if VerQueryValueW(
            data.as_ptr() as *const core::ffi::c_void,
            PCWSTR(sub_wide.as_ptr()),
            &mut val_ptr,
            &mut val_len,
        )
        .as_bool()
            && val_len > 0
            && !val_ptr.is_null()
        {
            let slice = std::slice::from_raw_parts(val_ptr as *const u16, val_len as usize);
            let nul = slice.iter().position(|&c| c == 0).unwrap_or(slice.len());
            let s = String::from_utf16_lossy(&slice[..nul]).trim().to_string();
            if !s.is_empty() {
                return Some(s);
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(left: i32, top: i32, right: i32, bottom: i32) -> RECT {
        RECT {
            left,
            top,
            right,
            bottom,
        }
    }

    #[test]
    fn rect_covers_monitor_cases() {
        let mon = r(0, 0, 1920, 1080);

        // Exact full monitor
        assert!(rect_covers_monitor(r(0, 0, 1920, 1080), mon));
        // 1px inset border still counts as covering
        assert!(rect_covers_monitor(r(1, 1, 1919, 1079), mon));
        // Multi-monitor spanning window covering primary
        assert!(rect_covers_monitor(r(-100, 0, 2560, 1080), mon));
        // Work-area maximized (below menu bar, above dock)
        assert!(!rect_covers_monitor(r(0, 28, 1920, 986), mon));
        // Fullscreen on secondary monitor
        assert!(!rect_covers_monitor(r(1920, 0, 3840, 1080), mon));
        // Normal windowed rect
        assert!(!rect_covers_monitor(r(120, 80, 1400, 900), mon));
    }

    #[test]
    fn excluded_window_ex_style_filters_transient_popups() {
        assert!(!is_excluded_window_ex_style(0));
        assert!(!is_excluded_window_ex_style(WS_EX_APPWINDOW.0));
        assert!(is_excluded_window_ex_style(WS_EX_TOOLWINDOW.0));
        assert!(is_excluded_window_ex_style(WS_EX_NOACTIVATE.0));
        assert!(is_excluded_window_ex_style(WS_EX_TRANSPARENT.0));
        assert!(!is_excluded_window_ex_style(
            WS_EX_TRANSPARENT.0 | WS_EX_APPWINDOW.0
        ));
    }
}
