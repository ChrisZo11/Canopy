use windows::Win32::Foundation::HWND;
use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
use windows::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, GetWindowThreadProcessId, IsHungAppWindow, IsIconic, IsWindow,
    SetForegroundWindow, SetWindowPos, ShowWindow, ShowWindowAsync, HWND_TOP, SWP_ASYNCWINDOWPOS,
    SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SW_RESTORE, SW_SHOW, SW_SHOWNA,
};

/// Shows `hwnd` and, when `do_activate` is true, brings it to the foreground.
pub fn show(hwnd: HWND, do_activate: bool) {
    unsafe {
        if hwnd.is_invalid() || !IsWindow(hwnd).as_bool() {
            return;
        }
        let _ = ShowWindow(hwnd, if do_activate { SW_SHOW } else { SW_SHOWNA });
    }
    if do_activate {
        activate(hwnd);
    }
}

/// Restores (if minimized) and brings `hwnd` to the foreground without blocking on hung windows.
pub fn activate(hwnd: HWND) {
    unsafe {
        if hwnd.is_invalid() || !IsWindow(hwnd).as_bool() {
            return;
        }
        if IsIconic(hwnd).as_bool() {
            let _ = ShowWindowAsync(hwnd, SW_RESTORE);
        }

        if SetForegroundWindow(hwnd).as_bool() {
            return;
        }

        if IsHungAppWindow(hwnd).as_bool() {
            return;
        }

        crate::hooks::inject_dummy_key();

        let _ = SetWindowPos(
            hwnd,
            HWND_TOP,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS,
        );

        if SetForegroundWindow(hwnd).as_bool() {
            return;
        }

        let fg = GetForegroundWindow();
        if !fg.is_invalid() && !IsHungAppWindow(fg).as_bool() {
            let cur_tid = GetCurrentThreadId();
            let fg_tid = GetWindowThreadProcessId(fg, None);
            let attached =
                fg_tid != 0 && fg_tid != cur_tid && AttachThreadInput(cur_tid, fg_tid, true).as_bool();
            let _ = SetForegroundWindow(hwnd);
            if attached {
                let _ = AttachThreadInput(cur_tid, fg_tid, false);
            }
        }
    }
}
