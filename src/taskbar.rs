use crate::runtime::{self, RuntimeState};
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, AtomicU64, Ordering};
use windows::core::w;
use windows::Win32::Foundation::{HWND, LPARAM, RECT};
use windows::Win32::System::SystemInformation::GetTickCount64;
use windows::Win32::System::Threading::{
    GetCurrentProcessId, OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::Shell::{
    SHAppBarMessage, ABM_GETSTATE, ABM_NEW, ABM_QUERYPOS, ABM_REMOVE, ABM_SETPOS, ABM_SETSTATE,
    ABS_AUTOHIDE, APPBARDATA,
};
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowExW, GetClassNameW, GetForegroundWindow, GetWindowThreadProcessId,
    IsWindowVisible, ShowWindow, SW_HIDE, SW_SHOW,
};

static RESTORE_NEEDED: AtomicBool = AtomicBool::new(false);
static HIDE_ENABLED: AtomicBool = AtomicBool::new(false);
static PREV_TASKBAR_STATE: AtomicU32 = AtomicU32::new(0);
static LAST_REHIDE_LOG_MS: AtomicU64 = AtomicU64::new(0);
static APPBAR_HWNDS: [AtomicIsize; 4] = [
    AtomicIsize::new(0),
    AtomicIsize::new(0),
    AtomicIsize::new(0),
    AtomicIsize::new(0),
];

pub fn set_hide_enabled(enabled: bool) {
    HIDE_ENABLED.store(enabled, Ordering::Release);
}

pub fn is_hide_enabled() -> bool {
    HIDE_ENABLED.load(Ordering::Acquire)
}

fn is_explorer_window(hwnd: HWND) -> bool {
    unsafe {
        let mut pid: u32 = 0;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == 0 {
            return false;
        }
        let Ok(h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return false;
        };
        let mut buf = [0u16; 512];
        let mut size = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(
            h,
            PROCESS_NAME_WIN32,
            windows::core::PWSTR(buf.as_mut_ptr()),
            &mut size,
        );
        let _ = windows::Win32::Foundation::CloseHandle(h);
        if ok.is_ok() && size > 0 {
            let path = String::from_utf16_lossy(&buf[..size as usize]).to_ascii_lowercase();
            return path.ends_with(r"\explorer.exe");
        }
        false
    }
}

fn find_primary_taskbar() -> Option<HWND> {
    unsafe {
        let mut after = HWND::default();
        loop {
            match FindWindowExW(None, after, w!("Shell_TrayWnd"), None) {
                Ok(h) if !h.is_invalid() => {
                    if is_explorer_window(h) {
                        return Some(h);
                    }
                    after = h;
                }
                _ => break,
            }
        }
    }
    None
}

fn collect_all_taskbars() -> Vec<HWND> {
    let mut list = Vec::new();
    unsafe {
        for cls in [w!("Shell_TrayWnd"), w!("Shell_SecondaryTrayWnd")] {
            let mut after = HWND::default();
            loop {
                match FindWindowExW(None, after, cls, None) {
                    Ok(h) if !h.is_invalid() => {
                        if is_explorer_window(h) {
                            list.push(h);
                        }
                        after = h;
                    }
                    _ => break,
                }
            }
        }
    }
    list
}

fn save_runtime_snapshot(dirty: bool) {
    let mut hwnds = Vec::new();
    for slot in &APPBAR_HWNDS {
        let v = slot.load(Ordering::Acquire);
        if v != 0 {
            hwnds.push(v);
        }
    }
    let state = RuntimeState {
        dirty,
        pid: unsafe { GetCurrentProcessId() },
        prev_taskbar_state: PREV_TASKBAR_STATE.load(Ordering::Acquire),
        appbar_hwnds: hwnds,
    };
    runtime::save(&state);
}

pub fn record_appbar_hwnd(hwnd: HWND) {
    let raw = hwnd.0 as isize;
    for slot in &APPBAR_HWNDS {
        if slot.load(Ordering::Acquire) == raw {
            return;
        }
    }
    for slot in &APPBAR_HWNDS {
        if slot
            .compare_exchange(0, raw, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
        {
            break;
        }
    }
    if RESTORE_NEEDED.load(Ordering::Acquire) {
        save_runtime_snapshot(true);
    }
}

pub fn unrecord_appbar_hwnd(hwnd: HWND) {
    let raw = hwnd.0 as isize;
    for slot in &APPBAR_HWNDS {
        if slot.load(Ordering::Acquire) == raw {
            slot.store(0, Ordering::Release);
        }
    }
    if RESTORE_NEEDED.load(Ordering::Acquire) {
        save_runtime_snapshot(true);
    }
}

pub fn register_appbar(hwnd: HWND, callback_msg: u32) {
    let mut abd = APPBARDATA {
        cbSize: std::mem::size_of::<APPBARDATA>() as u32,
        hWnd: hwnd,
        uCallbackMessage: callback_msg,
        ..Default::default()
    };
    unsafe {
        SHAppBarMessage(ABM_NEW, &mut abd);
    }
    record_appbar_hwnd(hwnd);
}

pub fn unregister_appbar(hwnd: HWND) {
    let mut abd = APPBARDATA {
        cbSize: std::mem::size_of::<APPBARDATA>() as u32,
        hWnd: hwnd,
        ..Default::default()
    };
    unsafe {
        SHAppBarMessage(ABM_REMOVE, &mut abd);
    }
    unrecord_appbar_hwnd(hwnd);
}

pub fn position_appbar(hwnd: HWND, edge: u32, rect: RECT) -> RECT {
    let mut abd = APPBARDATA {
        cbSize: std::mem::size_of::<APPBARDATA>() as u32,
        hWnd: hwnd,
        uEdge: edge,
        rc: rect,
        ..Default::default()
    };
    unsafe {
        SHAppBarMessage(ABM_QUERYPOS, &mut abd);
        // Re-apply desired thickness after QUERYPOS adjusts the outer boundary.
        let w = rect.right - rect.left;
        let h = rect.bottom - rect.top;
        match edge {
            1 => abd.rc.bottom = abd.rc.top + h, // ABE_TOP
            3 => abd.rc.top = abd.rc.bottom - h, // ABE_BOTTOM
            0 => abd.rc.right = abd.rc.left + w, // ABE_LEFT
            2 => abd.rc.left = abd.rc.right - w, // ABE_RIGHT
            _ => {}
        }
        SHAppBarMessage(ABM_SETPOS, &mut abd);
    }
    abd.rc
}

pub fn hide() {
    HIDE_ENABLED.store(true, Ordering::Release);
    let Some(primary) = find_primary_taskbar() else {
        log::warn!("Shell_TrayWnd not found when hiding taskbar");
        return;
    };

    unsafe {
        if !RESTORE_NEEDED.load(Ordering::Acquire) {
            let mut get_abd = APPBARDATA {
                cbSize: std::mem::size_of::<APPBARDATA>() as u32,
                hWnd: primary,
                ..Default::default()
            };
            let prev = SHAppBarMessage(ABM_GETSTATE, &mut get_abd) as u32;
            PREV_TASKBAR_STATE.store(prev, Ordering::Release);
        }

        RESTORE_NEEDED.store(true, Ordering::SeqCst);
        save_runtime_snapshot(true);

        if (PREV_TASKBAR_STATE.load(Ordering::Acquire) & ABS_AUTOHIDE) == 0 {
            let mut set_abd = APPBARDATA {
                cbSize: std::mem::size_of::<APPBARDATA>() as u32,
                hWnd: primary,
                lParam: LPARAM(ABS_AUTOHIDE as isize),
                ..Default::default()
            };
            SHAppBarMessage(ABM_SETSTATE, &mut set_abd);
        }

        for tb in collect_all_taskbars() {
            let _ = ShowWindow(tb, SW_HIDE);
        }
    }
    log::info!("Taskbar hidden");
}

pub fn rehide_only() {
    if !HIDE_ENABLED.load(Ordering::Acquire) {
        return;
    }
    unsafe {
        let mut hid_any = false;
        for tb in collect_all_taskbars() {
            if IsWindowVisible(tb).as_bool() {
                let _ = ShowWindow(tb, SW_HIDE);
                hid_any = true;
            }
        }
        if hid_any {
            let now = GetTickCount64();
            let last = LAST_REHIDE_LOG_MS.load(Ordering::Relaxed);
            if last == 0 || now.saturating_sub(last) >= 60_000 {
                LAST_REHIDE_LOG_MS.store(now, Ordering::Relaxed);
                log::info!("Re-hid visible taskbar");
            }
        }
    }
}

/// Idempotent emergency restore safe to call from crash/panic/console handlers.
pub fn emergency_restore() {
    if !RESTORE_NEEDED.swap(false, Ordering::SeqCst) {
        return;
    }
    HIDE_ENABLED.store(false, Ordering::Release);

    unsafe {
        for slot in &APPBAR_HWNDS {
            let raw = slot.swap(0, Ordering::AcqRel);
            if raw != 0 {
                let mut abd = APPBARDATA {
                    cbSize: std::mem::size_of::<APPBARDATA>() as u32,
                    hWnd: HWND(raw as *mut core::ffi::c_void),
                    ..Default::default()
                };
                SHAppBarMessage(ABM_REMOVE, &mut abd);
            }
        }

        if let Some(primary) = find_primary_taskbar() {
            let prev = PREV_TASKBAR_STATE.load(Ordering::Acquire);
            let mut abd = APPBARDATA {
                cbSize: std::mem::size_of::<APPBARDATA>() as u32,
                hWnd: primary,
                lParam: LPARAM(prev as isize),
                ..Default::default()
            };
            SHAppBarMessage(ABM_SETSTATE, &mut abd);
        }

        for tb in collect_all_taskbars() {
            let _ = ShowWindow(tb, SW_SHOW);
        }
    }

    save_runtime_snapshot(false);
}

/// Restores taskbar state from `runtime.json` if `dirty` is true (used at startup, `--restore`, `--watchdog`).
pub fn restore_from_runtime_file() -> bool {
    let state = runtime::load();
    if !state.dirty {
        return false;
    }

    unsafe {
        for raw in &state.appbar_hwnds {
            if *raw != 0 {
                let mut abd = APPBARDATA {
                    cbSize: std::mem::size_of::<APPBARDATA>() as u32,
                    hWnd: HWND(*raw as *mut core::ffi::c_void),
                    ..Default::default()
                };
                SHAppBarMessage(ABM_REMOVE, &mut abd);
            }
        }

        if let Some(primary) = find_primary_taskbar() {
            let mut abd = APPBARDATA {
                cbSize: std::mem::size_of::<APPBARDATA>() as u32,
                hWnd: primary,
                lParam: LPARAM(state.prev_taskbar_state as isize),
                ..Default::default()
            };
            SHAppBarMessage(ABM_SETSTATE, &mut abd);
        }

        for tb in collect_all_taskbars() {
            let _ = ShowWindow(tb, SW_SHOW);
        }
    }

    runtime::save(&RuntimeState {
        dirty: false,
        pid: state.pid,
        prev_taskbar_state: state.prev_taskbar_state,
        appbar_hwnds: Vec::new(),
    });
    true
}

pub fn is_taskbar_hwnd(hwnd: HWND) -> bool {
    let mut buf = [0u16; 64];
    let len = unsafe { GetClassNameW(hwnd, &mut buf) };
    if len <= 0 {
        return false;
    }
    let cls = String::from_utf16_lossy(&buf[..len as usize]);
    (cls == "Shell_TrayWnd" || cls == "Shell_SecondaryTrayWnd") && is_explorer_window(hwnd)
}

/// Returns true if the foreground window belongs to Windows Start Menu or Search UI.
pub fn is_start_or_search_foreground() -> bool {
    unsafe {
        let fg = GetForegroundWindow();
        if fg.is_invalid() {
            return false;
        }
        let mut cls_buf = [0u16; 128];
        let cls_len = GetClassNameW(fg, &mut cls_buf);
        if cls_len > 0 {
            let cls = String::from_utf16_lossy(&cls_buf[..cls_len as usize]);
            if cls == "Windows.UI.Core.CoreWindow" {
                return true;
            }
        }

        let mut pid: u32 = 0;
        GetWindowThreadProcessId(fg, Some(&mut pid));
        if pid == 0 {
            return false;
        }
        if let Ok(proc_handle) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) {
            let mut name_buf = [0u16; 512];
            let mut size = name_buf.len() as u32;
            let ok = QueryFullProcessImageNameW(
                proc_handle,
                PROCESS_NAME_WIN32,
                windows::core::PWSTR(name_buf.as_mut_ptr()),
                &mut size,
            );
            let _ = windows::Win32::Foundation::CloseHandle(proc_handle);
            if ok.is_ok() && size > 0 {
                let path = String::from_utf16_lossy(&name_buf[..size as usize]).to_ascii_lowercase();
                if path.ends_with(r"\startmenuexperiencehost.exe") || path.ends_with(r"\searchhost.exe") {
                    return true;
                }
            }
        }
        false
    }
}
