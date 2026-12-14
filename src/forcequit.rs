use crate::activate;
use crate::gfx::layered::{dip, primary_monitor_info};
use crate::tracker;
use std::cell::RefCell;
use std::collections::HashSet;
use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Gdi::{GetStockObject, HFONT, DEFAULT_GUI_FONT};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{OpenProcess, TerminateProcess, PROCESS_TERMINATE};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetWindowThreadProcessId, LoadCursorW,
    MessageBoxW, RegisterClassExW, SendMessageW, SetWindowPos, ShowWindow, CS_HREDRAW, CS_VREDRAW,
    HWND_TOPMOST, IDC_ARROW, IDOK, MB_ICONWARNING, MB_OKCANCEL, SWP_NOACTIVATE, SWP_NOMOVE,
    SWP_NOSIZE, SW_HIDE, WM_CLOSE, WM_COMMAND, WM_SETFONT, WNDCLASSEXW, WS_BORDER, WS_CAPTION,
    WS_CHILD, WS_EX_TOPMOST, WS_OVERLAPPED, WS_SYSMENU, WS_VISIBLE, WS_VSCROLL,
};

const IDC_LISTBOX: isize = 101;
const IDC_FORCE_QUIT: isize = 102;
const LB_ADDSTRING: u32 = 0x0180;
const LB_RESETCONTENT: u32 = 0x0184;
const LB_GETCURSEL: u32 = 0x0188;
const LBS_NOTIFY: u32 = 0x0001;
const BS_PUSHBUTTON: u32 = 0x0000;
const BN_CLICKED: u32 = 0;

struct ForceQuitEntry {
    name: String,
    pids: Vec<u32>,
}

struct ForceQuitState {
    hwnd: HWND,
    listbox: HWND,
    entries: Vec<ForceQuitEntry>,
}

thread_local! {
    static FORCE_QUIT: RefCell<Option<ForceQuitState>> = const { RefCell::new(None) };
}

pub fn show() {
    ensure_created();
    refresh();
    let hwnd = FORCE_QUIT.with(|fq| fq.borrow().as_ref().map(|s| s.hwnd));
    if let Some(h) = hwnd {
        unsafe {
            let _ = SetWindowPos(
                h,
                HWND_TOPMOST,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
        }
        activate::show(h, true);
    }
}

pub fn on_windows_changed() {
    let visible = FORCE_QUIT.with(|fq| {
        fq.borrow()
            .as_ref()
            .map(|s| unsafe {
                windows::Win32::UI::WindowsAndMessaging::IsWindowVisible(s.hwnd).as_bool()
            })
            .unwrap_or(false)
    });
    if visible {
        refresh();
    }
}

pub fn destroy() {
    FORCE_QUIT.with(|fq| {
        if let Some(state) = fq.borrow_mut().take() {
            unsafe {
                let _ = DestroyWindow(state.hwnd);
            }
        }
    });
}

fn ensure_created() {
    let exists = FORCE_QUIT.with(|fq| fq.borrow().is_some());
    if exists {
        return;
    }

    let (ml, mt, mw, mh, scale) = primary_monitor_info();
    let win_w = dip(340.0, scale);
    let win_h = dip(340.0, scale);
    let win_x = ml + (mw - win_w) / 2;
    let win_y = mt + (mh - win_h) / 2;

    unsafe {
        let Ok(hinst) = GetModuleHandleW(None) else {
            return;
        };
        let cls = w!("MacShellForceQuit");
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(fq_wndproc),
            hInstance: hinst.into(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: cls,
            ..Default::default()
        };
        let _ = RegisterClassExW(&wc);

        let Ok(hwnd) = CreateWindowExW(
            WS_EX_TOPMOST,
            cls,
            w!("Force Quit Applications"),
            WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU,
            win_x,
            win_y,
            win_w,
            win_h,
            None,
            None,
            hinst,
            None,
        ) else {
            return;
        };

        let pad = dip(12.0, scale);
        let btn_w = dip(104.0, scale);
        let btn_h = dip(28.0, scale);
        let client_w = win_w - dip(16.0, scale);
        let client_h = win_h - dip(38.0, scale);
        let list_h = (client_h - pad * 3 - btn_h).max(80);

        let listbox = CreateWindowExW(
            Default::default(),
            w!("LISTBOX"),
            None,
            WS_CHILD
                | WS_VISIBLE
                | WS_BORDER
                | WS_VSCROLL
                | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(LBS_NOTIFY),
            pad,
            pad,
            client_w - pad * 2,
            list_h,
            hwnd,
            windows::Win32::UI::WindowsAndMessaging::HMENU(IDC_LISTBOX as *mut core::ffi::c_void),
            hinst,
            None,
        )
        .unwrap_or_default();

        let btn = CreateWindowExW(
            Default::default(),
            w!("BUTTON"),
            w!("Force Quit"),
            WS_CHILD
                | WS_VISIBLE
                | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(BS_PUSHBUTTON),
            client_w - pad - btn_w,
            pad * 2 + list_h,
            btn_w,
            btn_h,
            hwnd,
            windows::Win32::UI::WindowsAndMessaging::HMENU(IDC_FORCE_QUIT as *mut core::ffi::c_void),
            hinst,
            None,
        )
        .unwrap_or_default();

        let font = GetStockObject(DEFAULT_GUI_FONT);
        if !font.is_invalid() {
            let hf = HFONT(font.0);
            let _ = SendMessageW(listbox, WM_SETFONT, WPARAM(hf.0 as usize), LPARAM(1));
            let _ = SendMessageW(btn, WM_SETFONT, WPARAM(hf.0 as usize), LPARAM(1));
        }

        FORCE_QUIT.with(|fq| {
            *fq.borrow_mut() = Some(ForceQuitState {
                hwnd,
                listbox,
                entries: Vec::new(),
            });
        });
    }
}

fn refresh() {
    let apps = tracker::snapshot();
    let mut entries = Vec::new();
    for app in apps {
        let mut seen = HashSet::new();
        let mut pids = Vec::new();
        for w in &app.windows {
            let mut pid: u32 = 0;
            unsafe {
                GetWindowThreadProcessId(*w, Some(&mut pid));
            }
            if pid != 0 && seen.insert(pid) {
                pids.push(pid);
            }
        }
        if !pids.is_empty() {
            entries.push(ForceQuitEntry {
                name: app.name,
                pids,
            });
        }
    }

    FORCE_QUIT.with(|fq| {
        if let Ok(mut guard) = fq.try_borrow_mut() {
            if let Some(s) = guard.as_mut() {
                unsafe {
                    let _ = SendMessageW(s.listbox, LB_RESETCONTENT, WPARAM(0), LPARAM(0));
                    for entry in &entries {
                        let wide: Vec<u16> =
                            OsStr::new(&entry.name).encode_wide().chain(Some(0)).collect();
                        let _ = SendMessageW(
                            s.listbox,
                            LB_ADDSTRING,
                            WPARAM(0),
                            LPARAM(wide.as_ptr() as isize),
                        );
                    }
                }
                s.entries = entries;
            }
        }
    });
}

unsafe extern "system" fn fq_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_COMMAND => {
            let id = (wparam.0 & 0xFFFF) as isize;
            let code = ((wparam.0 >> 16) & 0xFFFF) as u32;
            if id == IDC_FORCE_QUIT && code == BN_CLICKED {
                let target = FORCE_QUIT.with(|fq| {
                    let Ok(guard) = fq.try_borrow() else {
                        return None;
                    };
                    let s = guard.as_ref()?;
                    let sel = SendMessageW(s.listbox, LB_GETCURSEL, WPARAM(0), LPARAM(0)).0;
                    if sel < 0 || (sel as usize) >= s.entries.len() {
                        return None;
                    }
                    let e = &s.entries[sel as usize];
                    Some((e.name.clone(), e.pids.clone()))
                });

                if let Some((name, pids)) = target {
                    let prompt = format!("Force quit \"{name}\"? Unsaved data may be lost.");
                    let wide: Vec<u16> = OsStr::new(&prompt).encode_wide().chain(Some(0)).collect();
                    let res = MessageBoxW(
                        hwnd,
                        PCWSTR(wide.as_ptr()),
                        w!("Force Quit"),
                        MB_OKCANCEL | MB_ICONWARNING,
                    );
                    if res == IDOK {
                        for pid in pids {
                            if let Ok(h) = OpenProcess(PROCESS_TERMINATE, false, pid) {
                                let _ = TerminateProcess(h, 1);
                                let _ = CloseHandle(h);
                            }
                        }
                        refresh();
                    }
                }
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            let _ = ShowWindow(hwnd, SW_HIDE);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}
