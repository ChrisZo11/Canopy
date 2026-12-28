use crate::config;
use crate::msg::{
    WM_APP_QUIT, WM_APP_RELOAD_CONFIG, WM_APP_SHOW_ABOUT, WM_APP_SHOW_ABOUT_CANOPY,
    WM_APP_SHOW_FORCE_QUIT,
};
use crate::tray;
use std::ffi::OsStr;
use std::fs;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::Command;
use std::time::SystemTime;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::System::Power::SetSuspendState;
use windows::Win32::System::Shutdown::{
    ExitWindowsEx, LockWorkStation, EWX_LOGOFF, SHTDN_REASON_MAJOR_OTHER,
};
use windows::Win32::System::Threading::CREATE_NO_WINDOW;
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, DestroyMenu, MessageBoxW, PostMessageW, SetForegroundWindow,
    TrackPopupMenuEx, IDOK, MB_ICONQUESTION, MB_OKCANCEL, MF_POPUP, MF_SEPARATOR, MF_STRING,
    TPM_LEFTALIGN, TPM_RETURNCMD, TPM_RIGHTBUTTON, TPM_TOPALIGN, WM_NULL,
};

const CMD_ABOUT: usize = 3001;
const CMD_SETTINGS: usize = 3002;
const CMD_STORE: usize = 3003;
const CMD_FORCE_QUIT: usize = 3004;
const CMD_SLEEP: usize = 3005;
const CMD_RESTART: usize = 3006;
const CMD_SHUTDOWN: usize = 3007;
const CMD_LOCK: usize = 3008;
const CMD_LOGOUT: usize = 3009;
const CMD_EDIT_CONFIG: usize = 3010;
const CMD_RELOAD_CONFIG: usize = 3011;
const CMD_QUIT_CANOPY: usize = 3012;
const CMD_OPEN_LAUNCHER: usize = 3013;
const CMD_CHECK_UPDATES: usize = 3014;
const CMD_ABOUT_CANOPY: usize = 3015;
const CMD_RECENT_BASE: usize = 3100;

pub fn show(menu_hwnd: HWND, screen_x: i32, screen_y: i32, core_hwnd: HWND) {
    unsafe {
        let Ok(hmenu) = CreatePopupMenu() else {
            return;
        };

        let _ = AppendMenuW(hmenu, MF_STRING, CMD_ABOUT, w!("About This PC"));
        let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, None);
        let _ = AppendMenuW(hmenu, MF_STRING, CMD_SETTINGS, w!("System Settings…"));
        let _ = AppendMenuW(hmenu, MF_STRING, CMD_STORE, w!("App Store…"));

        let recents = collect_recent_items();
        if let Ok(sub_recent) = CreatePopupMenu() {
            if recents.is_empty() {
                let _ = AppendMenuW(
                    sub_recent,
                    MF_STRING | windows::Win32::UI::WindowsAndMessaging::MF_GRAYED,
                    0,
                    w!("(Empty)"),
                );
            } else {
                for (i, (label, _)) in recents.iter().enumerate() {
                    let wide: Vec<u16> = OsStr::new(label).encode_wide().chain(Some(0)).collect();
                    let _ = AppendMenuW(
                        sub_recent,
                        MF_STRING,
                        CMD_RECENT_BASE + i,
                        PCWSTR(wide.as_ptr()),
                    );
                }
            }
            let _ = AppendMenuW(hmenu, MF_POPUP, sub_recent.0 as usize, w!("Recent Items"));
        }

        let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, None);
        let _ = AppendMenuW(hmenu, MF_STRING, CMD_FORCE_QUIT, w!("Force Quit…"));

        let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, None);
        let _ = AppendMenuW(hmenu, MF_STRING, CMD_SLEEP, w!("Sleep"));
        let _ = AppendMenuW(hmenu, MF_STRING, CMD_RESTART, w!("Restart…"));
        let _ = AppendMenuW(hmenu, MF_STRING, CMD_SHUTDOWN, w!("Shut Down…"));

        let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, None);
        let _ = AppendMenuW(hmenu, MF_STRING, CMD_LOCK, w!("Lock Screen"));
        let _ = AppendMenuW(hmenu, MF_STRING, CMD_LOGOUT, w!("Log Out…"));

        let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, None);
        if let Ok(sub_ms) = CreatePopupMenu() {
            let _ = AppendMenuW(sub_ms, MF_STRING, CMD_OPEN_LAUNCHER, w!("Canopy Settings & Launcher…"));
            let _ = AppendMenuW(sub_ms, MF_STRING, CMD_ABOUT_CANOPY, w!("About Canopy"));
            if let Some(ver) = crate::updater::available_version() {
                let label = format!("Install Update (v{ver})…");
                let wide: Vec<u16> = OsStr::new(&label).encode_wide().chain(Some(0)).collect();
                let _ = AppendMenuW(sub_ms, MF_STRING, CMD_CHECK_UPDATES, PCWSTR(wide.as_ptr()));
            } else {
                let _ = AppendMenuW(sub_ms, MF_STRING, CMD_CHECK_UPDATES, w!("Check for Updates…"));
            }
            let _ = AppendMenuW(sub_ms, MF_SEPARATOR, 0, None);
            let _ = AppendMenuW(sub_ms, MF_STRING, CMD_EDIT_CONFIG, w!("Edit Config (JSON)"));
            let _ = AppendMenuW(sub_ms, MF_STRING, CMD_RELOAD_CONFIG, w!("Reload Config"));
            let _ = AppendMenuW(sub_ms, MF_STRING, CMD_QUIT_CANOPY, w!("Quit Canopy"));
            let _ = AppendMenuW(hmenu, MF_POPUP, sub_ms.0 as usize, w!("Canopy"));
        }

        let _ = SetForegroundWindow(menu_hwnd);
        let cmd = TrackPopupMenuEx(
            hmenu,
            (TPM_LEFTALIGN | TPM_TOPALIGN | TPM_RIGHTBUTTON | TPM_RETURNCMD).0,
            screen_x,
            screen_y,
            menu_hwnd,
            None,
        );
        let _ = PostMessageW(menu_hwnd, WM_NULL, WPARAM(0), LPARAM(0));
        let _ = DestroyMenu(hmenu);

        let id = cmd.0 as usize;
        if id == 0 {
            return;
        }
        if id >= CMD_RECENT_BASE && id < CMD_RECENT_BASE + recents.len() {
            let path = &recents[id - CMD_RECENT_BASE].1;
            crate::launcher::open(path);
            return;
        }

        match id {
            CMD_ABOUT => {
                let _ = PostMessageW(core_hwnd, WM_APP_SHOW_ABOUT, WPARAM(0), LPARAM(0));
            }
            CMD_SETTINGS => {
                crate::launcher::open("ms-settings:");
            }
            CMD_STORE => {
                crate::launcher::open("ms-windows-store:");
            }
            CMD_FORCE_QUIT => {
                let _ = PostMessageW(core_hwnd, WM_APP_SHOW_FORCE_QUIT, WPARAM(0), LPARAM(0));
            }
            CMD_SLEEP => {
                let _ = SetSuspendState(false, false, false);
            }
            CMD_RESTART => {
                if confirm(menu_hwnd, w!("Are you sure you want to restart your PC?"), w!("Restart")) {
                    run_shutdown(&["/r", "/t", "0"]);
                }
            }
            CMD_SHUTDOWN => {
                if confirm(menu_hwnd, w!("Are you sure you want to shut down your PC?"), w!("Shut Down")) {
                    run_shutdown(&["/s", "/t", "0"]);
                }
            }
            CMD_LOCK => {
                let _ = LockWorkStation();
            }
            CMD_LOGOUT => {
                if confirm(menu_hwnd, w!("Are you sure you want to log out?"), w!("Log Out")) {
                    let _ = ExitWindowsEx(EWX_LOGOFF, SHTDN_REASON_MAJOR_OTHER);
                }
            }
            CMD_OPEN_LAUNCHER => crate::launcher_ui::open_or_focus_launcher(),
            CMD_ABOUT_CANOPY => {
                let _ = PostMessageW(core_hwnd, WM_APP_SHOW_ABOUT_CANOPY, WPARAM(0), LPARAM(0));
            }
            CMD_CHECK_UPDATES => crate::launcher_ui::open_or_focus_launcher_for_update(),
            CMD_EDIT_CONFIG => tray::open_config_in_editor(),
            CMD_RELOAD_CONFIG => {
                let _ = PostMessageW(core_hwnd, WM_APP_RELOAD_CONFIG, WPARAM(0), LPARAM(0));
            }
            CMD_QUIT_CANOPY => {
                let _ = PostMessageW(core_hwnd, WM_APP_QUIT, WPARAM(0), LPARAM(0));
            }
            _ => {}
        }
    }
}

unsafe fn confirm(parent: HWND, text: PCWSTR, title: PCWSTR) -> bool {
    MessageBoxW(parent, text, title, MB_OKCANCEL | MB_ICONQUESTION) == IDOK
}

fn run_shutdown(args: &[&str]) {
    let system_root = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
    let shutdown_exe = PathBuf::from(system_root)
        .join("System32")
        .join("shutdown.exe");
    if let Err(e) = Command::new(&shutdown_exe)
        .args(args)
        .creation_flags(CREATE_NO_WINDOW.0)
        .spawn()
    {
        log::warn!("Failed to launch {}: {e}", shutdown_exe.display());
    }
}

fn collect_recent_items() -> Vec<(String, PathBuf)> {
    let Ok(appdata) = std::env::var("APPDATA") else {
        return Vec::new();
    };
    let dir = PathBuf::from(appdata)
        .join("Microsoft")
        .join("Windows")
        .join("Recent");
    let Ok(entries) = fs::read_dir(&dir) else {
        return Vec::new();
    };

    let mut items: Vec<(SystemTime, String, PathBuf)> = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let is_lnk = path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.eq_ignore_ascii_case("lnk"))
            .unwrap_or(false);
        if !is_lnk {
            continue;
        }
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        let mtime = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
        let mut label = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("Item")
            .to_string();
        if label.chars().count() > 40 {
            label = label.chars().take(39).collect::<String>() + "…";
        }
        items.push((mtime, label, path));
    }

    items.sort_by(|a, b| b.0.cmp(&a.0));
    items.truncate(10);
    items
        .into_iter()
        .map(|(_, label, path)| (label, path))
        .collect()
}

const _: fn() = || {
    let _ = config::config_path;
};
