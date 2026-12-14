use crate::activate;
use crate::msg::{
    INJECT_MAGIC, WM_APP_SHOW_ABOUT, WM_APP_SHOW_FORCE_QUIT, WM_APP_TOGGLE_SPOTLIGHT,
};
use crate::tray;
use std::thread;
use std::time::Duration;
use windows::core::w;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, VIRTUAL_KEY,
    VK_CONTROL, VK_F1, VK_F11, VK_F5, VK_OEM_MINUS, VK_OEM_PLUS, VK_SHIFT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, DestroyMenu, IsHungAppWindow, IsIconic, IsWindow, IsZoomed,
    PostMessageW, SetForegroundWindow, SetWindowPos, ShowWindow, ShowWindowAsync, TrackPopupMenuEx,
    MF_SEPARATOR, MF_STRING, SWP_NOACTIVATE, SWP_NOZORDER, SW_MAXIMIZE, SW_MINIMIZE, SW_RESTORE,
    TPM_LEFTALIGN, TPM_RETURNCMD, TPM_RIGHTBUTTON, TPM_TOPALIGN, WM_CLOSE, WM_NULL,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum AppMenuKind {
    File,
    Edit,
    View,
    Window,
    Help,
}

impl AppMenuKind {
    pub const ALL: [AppMenuKind; 5] = [
        AppMenuKind::File,
        AppMenuKind::Edit,
        AppMenuKind::View,
        AppMenuKind::Window,
        AppMenuKind::Help,
    ];

    pub fn label(self) -> &'static str {
        match self {
            AppMenuKind::File => "File",
            AppMenuKind::Edit => "Edit",
            AppMenuKind::View => "View",
            AppMenuKind::Window => "Window",
            AppMenuKind::Help => "Help",
        }
    }
}

const CMD_FILE_NEW_WINDOW: usize = 5001;
const CMD_FILE_NEW_TAB: usize = 5002;
const CMD_FILE_OPEN: usize = 5003;
const CMD_FILE_SAVE: usize = 5004;
const CMD_FILE_SAVE_AS: usize = 5005;
const CMD_FILE_PRINT: usize = 5006;
const CMD_FILE_CLOSE_TAB: usize = 5007;
const CMD_FILE_CLOSE_WINDOW: usize = 5008;

const CMD_EDIT_UNDO: usize = 5101;
const CMD_EDIT_REDO: usize = 5102;
const CMD_EDIT_CUT: usize = 5103;
const CMD_EDIT_COPY: usize = 5104;
const CMD_EDIT_PASTE: usize = 5105;
const CMD_EDIT_SELECT_ALL: usize = 5106;
const CMD_EDIT_FIND: usize = 5107;

const CMD_VIEW_ZOOM_IN: usize = 5201;
const CMD_VIEW_ZOOM_OUT: usize = 5202;
const CMD_VIEW_ACTUAL: usize = 5203;
const CMD_VIEW_RELOAD: usize = 5204;
const CMD_VIEW_FULLSCREEN: usize = 5205;

const CMD_WIN_MINIMIZE: usize = 5301;
const CMD_WIN_MAXIMIZE: usize = 5302;
const CMD_WIN_CENTER: usize = 5303;
const CMD_WIN_TILE_LEFT: usize = 5304;
const CMD_WIN_TILE_RIGHT: usize = 5305;
const CMD_WIN_FORCE_QUIT: usize = 5306;

const CMD_HELP_SPOTLIGHT: usize = 5401;
const CMD_HELP_APP: usize = 5402;
const CMD_HELP_EDIT_CFG: usize = 5403;
const CMD_HELP_ABOUT: usize = 5404;

pub fn show(
    menu_hwnd: HWND,
    screen_x: i32,
    screen_y: i32,
    core_hwnd: HWND,
    target_hwnd: HWND,
    kind: AppMenuKind,
) {
    unsafe {
        let Ok(hmenu) = CreatePopupMenu() else {
            return;
        };

        match kind {
            AppMenuKind::File => {
                let _ = AppendMenuW(hmenu, MF_STRING, CMD_FILE_NEW_WINDOW, w!("New Window\tCtrl+N"));
                let _ = AppendMenuW(hmenu, MF_STRING, CMD_FILE_NEW_TAB, w!("New Tab\tCtrl+T"));
                let _ = AppendMenuW(hmenu, MF_STRING, CMD_FILE_OPEN, w!("Open…\tCtrl+O"));
                let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, None);
                let _ = AppendMenuW(hmenu, MF_STRING, CMD_FILE_SAVE, w!("Save\tCtrl+S"));
                let _ = AppendMenuW(hmenu, MF_STRING, CMD_FILE_SAVE_AS, w!("Save As…\tCtrl+Shift+S"));
                let _ = AppendMenuW(hmenu, MF_STRING, CMD_FILE_PRINT, w!("Print…\tCtrl+P"));
                let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, None);
                let _ = AppendMenuW(hmenu, MF_STRING, CMD_FILE_CLOSE_TAB, w!("Close Tab\tCtrl+W"));
                let _ = AppendMenuW(hmenu, MF_STRING, CMD_FILE_CLOSE_WINDOW, w!("Close Window\tAlt+F4"));
            }
            AppMenuKind::Edit => {
                let _ = AppendMenuW(hmenu, MF_STRING, CMD_EDIT_UNDO, w!("Undo\tCtrl+Z"));
                let _ = AppendMenuW(hmenu, MF_STRING, CMD_EDIT_REDO, w!("Redo\tCtrl+Y"));
                let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, None);
                let _ = AppendMenuW(hmenu, MF_STRING, CMD_EDIT_CUT, w!("Cut\tCtrl+X"));
                let _ = AppendMenuW(hmenu, MF_STRING, CMD_EDIT_COPY, w!("Copy\tCtrl+C"));
                let _ = AppendMenuW(hmenu, MF_STRING, CMD_EDIT_PASTE, w!("Paste\tCtrl+V"));
                let _ = AppendMenuW(hmenu, MF_STRING, CMD_EDIT_SELECT_ALL, w!("Select All\tCtrl+A"));
                let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, None);
                let _ = AppendMenuW(hmenu, MF_STRING, CMD_EDIT_FIND, w!("Find…\tCtrl+F"));
            }
            AppMenuKind::View => {
                let _ = AppendMenuW(hmenu, MF_STRING, CMD_VIEW_ZOOM_IN, w!("Zoom In\tCtrl++"));
                let _ = AppendMenuW(hmenu, MF_STRING, CMD_VIEW_ZOOM_OUT, w!("Zoom Out\tCtrl+-"));
                let _ = AppendMenuW(hmenu, MF_STRING, CMD_VIEW_ACTUAL, w!("Actual Size\tCtrl+0"));
                let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, None);
                let _ = AppendMenuW(hmenu, MF_STRING, CMD_VIEW_RELOAD, w!("Reload\tF5"));
                let _ = AppendMenuW(hmenu, MF_STRING, CMD_VIEW_FULLSCREEN, w!("Toggle Full Screen\tF11"));
            }
            AppMenuKind::Window => {
                let _ = AppendMenuW(hmenu, MF_STRING, CMD_WIN_MINIMIZE, w!("Minimize"));
                let _ = AppendMenuW(hmenu, MF_STRING, CMD_WIN_MAXIMIZE, w!("Maximize / Restore"));
                let _ = AppendMenuW(hmenu, MF_STRING, CMD_WIN_CENTER, w!("Center Window"));
                let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, None);
                let _ = AppendMenuW(hmenu, MF_STRING, CMD_WIN_TILE_LEFT, w!("Tile Left Half"));
                let _ = AppendMenuW(hmenu, MF_STRING, CMD_WIN_TILE_RIGHT, w!("Tile Right Half"));
                let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, None);
                let _ = AppendMenuW(hmenu, MF_STRING, CMD_WIN_FORCE_QUIT, w!("Force Quit…"));
            }
            AppMenuKind::Help => {
                let _ = AppendMenuW(hmenu, MF_STRING, CMD_HELP_SPOTLIGHT, w!("Spotlight Search"));
                let _ = AppendMenuW(hmenu, MF_STRING, CMD_HELP_APP, w!("App Help\tF1"));
                let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, None);
                let _ = AppendMenuW(hmenu, MF_STRING, CMD_HELP_EDIT_CFG, w!("Edit MacShell Config"));
                let _ = AppendMenuW(hmenu, MF_STRING, CMD_HELP_ABOUT, w!("About This PC"));
            }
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

        match id {
            CMD_FILE_NEW_WINDOW => send_combo(target_hwnd, &[VK_CONTROL], VIRTUAL_KEY(b'N' as u16)),
            CMD_FILE_NEW_TAB => send_combo(target_hwnd, &[VK_CONTROL], VIRTUAL_KEY(b'T' as u16)),
            CMD_FILE_OPEN => send_combo(target_hwnd, &[VK_CONTROL], VIRTUAL_KEY(b'O' as u16)),
            CMD_FILE_SAVE => send_combo(target_hwnd, &[VK_CONTROL], VIRTUAL_KEY(b'S' as u16)),
            CMD_FILE_SAVE_AS => {
                send_combo(target_hwnd, &[VK_CONTROL, VK_SHIFT], VIRTUAL_KEY(b'S' as u16));
            }
            CMD_FILE_PRINT => send_combo(target_hwnd, &[VK_CONTROL], VIRTUAL_KEY(b'P' as u16)),
            CMD_FILE_CLOSE_TAB => send_combo(target_hwnd, &[VK_CONTROL], VIRTUAL_KEY(b'W' as u16)),
            CMD_FILE_CLOSE_WINDOW => {
                if is_valid_target(target_hwnd) {
                    let _ = PostMessageW(target_hwnd, WM_CLOSE, WPARAM(0), LPARAM(0));
                }
            }
            CMD_EDIT_UNDO => send_combo(target_hwnd, &[VK_CONTROL], VIRTUAL_KEY(b'Z' as u16)),
            CMD_EDIT_REDO => send_combo(target_hwnd, &[VK_CONTROL], VIRTUAL_KEY(b'Y' as u16)),
            CMD_EDIT_CUT => send_combo(target_hwnd, &[VK_CONTROL], VIRTUAL_KEY(b'X' as u16)),
            CMD_EDIT_COPY => send_combo(target_hwnd, &[VK_CONTROL], VIRTUAL_KEY(b'C' as u16)),
            CMD_EDIT_PASTE => send_combo(target_hwnd, &[VK_CONTROL], VIRTUAL_KEY(b'V' as u16)),
            CMD_EDIT_SELECT_ALL => send_combo(target_hwnd, &[VK_CONTROL], VIRTUAL_KEY(b'A' as u16)),
            CMD_EDIT_FIND => send_combo(target_hwnd, &[VK_CONTROL], VIRTUAL_KEY(b'F' as u16)),
            CMD_VIEW_ZOOM_IN => send_combo(target_hwnd, &[VK_CONTROL], VK_OEM_PLUS),
            CMD_VIEW_ZOOM_OUT => send_combo(target_hwnd, &[VK_CONTROL], VK_OEM_MINUS),
            CMD_VIEW_ACTUAL => send_combo(target_hwnd, &[VK_CONTROL], VIRTUAL_KEY(b'0' as u16)),
            CMD_VIEW_RELOAD => send_combo(target_hwnd, &[], VK_F5),
            CMD_VIEW_FULLSCREEN => send_combo(target_hwnd, &[], VK_F11),
            CMD_WIN_MINIMIZE => {
                if is_valid_target(target_hwnd) {
                    let _ = ShowWindowAsync(target_hwnd, SW_MINIMIZE);
                }
            }
            CMD_WIN_MAXIMIZE => {
                if is_valid_target(target_hwnd) {
                    let sw = if IsZoomed(target_hwnd).as_bool() {
                        SW_RESTORE
                    } else {
                        SW_MAXIMIZE
                    };
                    let _ = ShowWindowAsync(target_hwnd, sw);
                }
            }
            CMD_WIN_CENTER => position_window(target_hwnd, WinAlign::Center),
            CMD_WIN_TILE_LEFT => position_window(target_hwnd, WinAlign::LeftHalf),
            CMD_WIN_TILE_RIGHT => position_window(target_hwnd, WinAlign::RightHalf),
            CMD_WIN_FORCE_QUIT => {
                let _ = PostMessageW(core_hwnd, WM_APP_SHOW_FORCE_QUIT, WPARAM(0), LPARAM(0));
            }
            CMD_HELP_SPOTLIGHT => {
                let _ = PostMessageW(core_hwnd, WM_APP_TOGGLE_SPOTLIGHT, WPARAM(0), LPARAM(0));
            }
            CMD_HELP_APP => send_combo(target_hwnd, &[], VK_F1),
            CMD_HELP_EDIT_CFG => tray::open_config_in_editor(),
            CMD_HELP_ABOUT => {
                let _ = PostMessageW(core_hwnd, WM_APP_SHOW_ABOUT, WPARAM(0), LPARAM(0));
            }
            _ => {}
        }
    }
}

enum WinAlign {
    Center,
    LeftHalf,
    RightHalf,
}

fn is_valid_target(hwnd: HWND) -> bool {
    !hwnd.is_invalid() && unsafe { IsWindow(hwnd).as_bool() }
}

unsafe fn position_window(target_hwnd: HWND, align: WinAlign) {
    if !is_valid_target(target_hwnd) || IsHungAppWindow(target_hwnd).as_bool() {
        return;
    }
    if IsIconic(target_hwnd).as_bool() || IsZoomed(target_hwnd).as_bool() {
        let _ = ShowWindow(target_hwnd, SW_RESTORE);
    }
    let hmon = MonitorFromWindow(target_hwnd, MONITOR_DEFAULTTONEAREST);
    let mut mi = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    if !GetMonitorInfoW(hmon, &mut mi).as_bool() {
        return;
    }
    let work = mi.rcWork;
    let ww = (work.right - work.left).max(200);
    let wh = (work.bottom - work.top).max(200);

    let (x, y, w, h) = match align {
        WinAlign::Center => {
            let cw = ((ww as f32) * 0.72).round() as i32;
            let ch = ((wh as f32) * 0.78).round() as i32;
            (work.left + (ww - cw) / 2, work.top + (wh - ch) / 2, cw, ch)
        }
        WinAlign::LeftHalf => (work.left, work.top, ww / 2, wh),
        WinAlign::RightHalf => (work.left + ww / 2, work.top, ww - ww / 2, wh),
    };

    let _ = SetWindowPos(
        target_hwnd,
        None,
        x,
        y,
        w,
        h,
        SWP_NOZORDER | SWP_NOACTIVATE,
    );
    activate::activate(target_hwnd);
}

fn make_key_input(vk: VIRTUAL_KEY, key_up: bool) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: 0,
                dwFlags: if key_up { KEYEVENTF_KEYUP } else { Default::default() },
                time: 0,
                dwExtraInfo: INJECT_MAGIC,
            },
        },
    }
}

unsafe fn send_combo(target_hwnd: HWND, mods: &[VIRTUAL_KEY], key: VIRTUAL_KEY) {
    if is_valid_target(target_hwnd) {
        activate::activate(target_hwnd);
        thread::sleep(Duration::from_millis(35));
    }
    let mut inputs = Vec::with_capacity(mods.len() * 2 + 2);
    for &m in mods {
        inputs.push(make_key_input(m, false));
    }
    inputs.push(make_key_input(key, false));
    inputs.push(make_key_input(key, true));
    for &m in mods.iter().rev() {
        inputs.push(make_key_input(m, true));
    }
    SendInput(&inputs, std::mem::size_of::<INPUT>() as i32);
}
