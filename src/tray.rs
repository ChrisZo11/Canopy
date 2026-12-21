use crate::config;
use crate::msg::{
    TRAY_ICON_ID, WM_APP_QUIT, WM_APP_RELOAD_CONFIG, WM_APP_SHOW_ABOUT_CANOPY, WM_APP_TRAY,
};
use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, POINT, WPARAM};
use windows::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, DestroyMenu, GetCursorPos, LoadIconW, PostMessageW,
    SetForegroundWindow, TrackPopupMenuEx, IDI_APPLICATION, MF_SEPARATOR, MF_STRING, TPM_LEFTALIGN,
    TPM_RETURNCMD, TPM_RIGHTBUTTON, WM_NULL,
};

const CMD_EDIT_CONFIG: usize = 1001;
const CMD_RELOAD_CONFIG: usize = 1002;
const CMD_QUIT: usize = 1003;
const CMD_OPEN_LAUNCHER: usize = 1004;
const CMD_CHECK_UPDATES: usize = 1005;
const CMD_ABOUT_CANOPY: usize = 1006;

pub struct TrayIcon {
    hwnd: HWND,
    added: bool,
}

impl TrayIcon {
    pub fn new(hwnd: HWND) -> Self {
        Self { hwnd, added: false }
    }

    pub fn show(&mut self) {
        if self.added {
            return;
        }
        unsafe {
            let mut icon = crate::gfx::layered::load_app_icon(true);
            if icon.is_invalid() {
                icon = LoadIconW(None, IDI_APPLICATION).unwrap_or_default();
            }
            let mut nid = NOTIFYICONDATAW {
                cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
                hWnd: self.hwnd,
                uID: TRAY_ICON_ID,
                uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
                uCallbackMessage: WM_APP_TRAY,
                hIcon: icon,
                ..Default::default()
            };
            let tip: Vec<u16> = OsStr::new("Canopy").encode_wide().chain(Some(0)).collect();
            let len = tip.len().min(nid.szTip.len());
            nid.szTip[..len].copy_from_slice(&tip[..len]);

            if Shell_NotifyIconW(NIM_ADD, &nid).as_bool() {
                self.added = true;
            }
        }
    }

    pub fn remove(&mut self) {
        if !self.added {
            return;
        }
        unsafe {
            let nid = NOTIFYICONDATAW {
                cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
                hWnd: self.hwnd,
                uID: TRAY_ICON_ID,
                ..Default::default()
            };
            let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
        }
        self.added = false;
    }

    pub fn handle_menu(&self) {
        unsafe {
            let Ok(hmenu) = CreatePopupMenu() else {
                return;
            };
            let _ = AppendMenuW(hmenu, MF_STRING, CMD_OPEN_LAUNCHER, w!("Open Canopy Launcher…"));
            let _ = AppendMenuW(hmenu, MF_STRING, CMD_ABOUT_CANOPY, w!("About Canopy"));
            if let Some(ver) = crate::updater::available_version() {
                let label = format!("Install Update (v{ver})…");
                let wide: Vec<u16> = OsStr::new(&label).encode_wide().chain(Some(0)).collect();
                let _ = AppendMenuW(hmenu, MF_STRING, CMD_CHECK_UPDATES, PCWSTR(wide.as_ptr()));
            } else {
                let _ = AppendMenuW(hmenu, MF_STRING, CMD_CHECK_UPDATES, w!("Check for Updates…"));
            }
            let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, None);
            let _ = AppendMenuW(hmenu, MF_STRING, CMD_EDIT_CONFIG, w!("Edit Config (JSON)"));
            let _ = AppendMenuW(hmenu, MF_STRING, CMD_RELOAD_CONFIG, w!("Reload Config"));
            let _ = AppendMenuW(hmenu, MF_STRING, CMD_QUIT, w!("Quit Canopy"));

            let mut pt = POINT::default();
            let _ = GetCursorPos(&mut pt);
            let _ = SetForegroundWindow(self.hwnd);
            let cmd = TrackPopupMenuEx(
                hmenu,
                (TPM_LEFTALIGN | TPM_RIGHTBUTTON | TPM_RETURNCMD).0,
                pt.x,
                pt.y,
                self.hwnd,
                None,
            );
            let _ = PostMessageW(self.hwnd, WM_NULL, WPARAM(0), LPARAM(0));
            let _ = DestroyMenu(hmenu);

            match cmd.0 as usize {
                CMD_OPEN_LAUNCHER => crate::launcher_ui::open_or_focus_launcher(),
                CMD_ABOUT_CANOPY => {
                    let _ = PostMessageW(self.hwnd, WM_APP_SHOW_ABOUT_CANOPY, WPARAM(0), LPARAM(0));
                }
                CMD_CHECK_UPDATES => crate::launcher_ui::open_or_focus_launcher_for_update(),
                CMD_EDIT_CONFIG => open_config_in_editor(),
                CMD_RELOAD_CONFIG => {
                    let _ = PostMessageW(self.hwnd, WM_APP_RELOAD_CONFIG, WPARAM(0), LPARAM(0));
                }
                CMD_QUIT => {
                    let _ = PostMessageW(self.hwnd, WM_APP_QUIT, WPARAM(0), LPARAM(0));
                }
                _ => {}
            }
        }
    }
}

impl Drop for TrayIcon {
    fn drop(&mut self) {
        self.remove();
    }
}

pub fn open_config_in_editor() {
    let path = config::config_path();
    crate::launcher::open(&path);
}
