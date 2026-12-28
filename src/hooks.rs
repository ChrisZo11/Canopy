use crate::config::Config;
use crate::msg::{
    INJECT_MAGIC, WM_APP_NOTCH_VOLUME_HUD, WM_APP_SWITCHER_CANCEL, WM_APP_SWITCHER_COMMIT,
    WM_APP_SWITCHER_NEXT, WM_APP_SWITCHER_PREV, WM_APP_SWITCHER_QUIT_SELECTED,
    WM_APP_SWITCHER_SAME_APP_NEXT, WM_APP_TOGGLE_SPOTLIGHT,
};
use crate::tracker;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, AtomicU8, Ordering};
use std::thread;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, VIRTUAL_KEY,
    VK_ESCAPE, VK_LCONTROL, VK_LMENU, VK_LSHIFT, VK_LWIN, VK_OEM_3, VK_RCONTROL, VK_RMENU,
    VK_RSHIFT, VK_RWIN, VK_SPACE, VK_TAB, VK_VOLUME_DOWN, VK_VOLUME_MUTE, VK_VOLUME_UP,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DispatchMessageW, GetMessageW, PostMessageW, PostThreadMessageW,
    SetWindowsHookExW, TranslateMessage, UnhookWindowsHookEx, HHOOK, KBDLLHOOKSTRUCT, MSG,
    WH_KEYBOARD_LL, WM_KEYDOWN, WM_KEYUP, WM_QUIT, WM_SYSKEYDOWN, WM_SYSKEYUP,
};

const SPOTLIGHT_ALT_SPACE: u8 = 0;
const SPOTLIGHT_WIN_SPACE: u8 = 1;
const SPOTLIGHT_CTRL_SPACE: u8 = 2;

static CORE_HWND: AtomicIsize = AtomicIsize::new(0);
static HOOK_THREAD_ID: AtomicU32 = AtomicU32::new(0);

static SWITCHER_ENABLED: AtomicBool = AtomicBool::new(true);
static SPOTLIGHT_MOD: AtomicU8 = AtomicU8::new(SPOTLIGHT_ALT_SPACE);
static WIN_KEY_SPOTLIGHT: AtomicBool = AtomicBool::new(false);
static SWITCHER_ACTIVE: AtomicBool = AtomicBool::new(false);

static LCTRL_DOWN: AtomicBool = AtomicBool::new(false);
static RCTRL_DOWN: AtomicBool = AtomicBool::new(false);
static LALT_DOWN: AtomicBool = AtomicBool::new(false);
static RALT_DOWN: AtomicBool = AtomicBool::new(false);
static LSHIFT_DOWN: AtomicBool = AtomicBool::new(false);
static RSHIFT_DOWN: AtomicBool = AtomicBool::new(false);
static LWIN_DOWN: AtomicBool = AtomicBool::new(false);
static RWIN_DOWN: AtomicBool = AtomicBool::new(false);

static ALT_MASKED: AtomicBool = AtomicBool::new(false);
static WIN_MASKED: AtomicBool = AtomicBool::new(false);
static WIN_BARE: AtomicBool = AtomicBool::new(false);

/// Sends a harmless reserved virtual key (`0xE8`) tagged with `INJECT_MAGIC`
/// so Windows masks Win/Alt menu activation or refreshes the caller's input lock.
pub(crate) fn inject_dummy_key() {
    let inputs = [
        INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: VIRTUAL_KEY(0xE8),
                    wScan: 0,
                    dwFlags: Default::default(),
                    time: 0,
                    dwExtraInfo: INJECT_MAGIC,
                },
            },
        },
        INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: VIRTUAL_KEY(0xE8),
                    wScan: 0,
                    dwFlags: KEYEVENTF_KEYUP,
                    time: 0,
                    dwExtraInfo: INJECT_MAGIC,
                },
            },
        },
    ];
    unsafe {
        SendInput(&inputs, std::mem::size_of::<INPUT>() as i32);
    }
}

pub fn install(core_hwnd: HWND, cfg: &Config) {
    CORE_HWND.store(core_hwnd.0 as isize, Ordering::SeqCst);
    apply_config(cfg);

    thread::Builder::new()
        .name("ll-hooks".into())
        .spawn(|| unsafe {
            HOOK_THREAD_ID.store(GetCurrentThreadId(), Ordering::SeqCst);
            let hhook: HHOOK =
                match SetWindowsHookExW(WH_KEYBOARD_LL, Some(ll_keyboard_proc), None, 0) {
                    Ok(h) => h,
                    Err(e) => {
                        log::error!("SetWindowsHookExW(WH_KEYBOARD_LL) failed: {e}");
                        return;
                    }
                };
            let mut msg = MSG::default();
            while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            let _ = UnhookWindowsHookEx(hhook);
            HOOK_THREAD_ID.store(0, Ordering::SeqCst);
        })
        .ok();
}

pub fn uninstall() {
    let tid = HOOK_THREAD_ID.load(Ordering::Acquire);
    if tid != 0 {
        unsafe {
            let _ = PostThreadMessageW(tid, WM_QUIT, WPARAM(0), LPARAM(0));
        }
    }
}

pub fn apply_config(cfg: &Config) {
    SWITCHER_ENABLED.store(cfg.switcher.enabled, Ordering::Release);
    WIN_KEY_SPOTLIGHT.store(
        cfg.win_key.eq_ignore_ascii_case("spotlight"),
        Ordering::Release,
    );
    let mod_val = match cfg.spotlight.hotkey.to_ascii_lowercase().as_str() {
        "win+space" => SPOTLIGHT_WIN_SPACE,
        "ctrl+space" => SPOTLIGHT_CTRL_SPACE,
        _ => SPOTLIGHT_ALT_SPACE,
    };
    SPOTLIGHT_MOD.store(mod_val, Ordering::Release);
}

pub fn clear_switcher_active() {
    SWITCHER_ACTIVE.store(false, Ordering::Release);
}

fn post_core(msg: u32) {
    let raw = CORE_HWND.load(Ordering::Acquire);
    if raw != 0 {
        let hwnd = HWND(raw as *mut core::ffi::c_void);
        unsafe {
            let _ = PostMessageW(hwnd, msg, WPARAM(0), LPARAM(0));
        }
    }
}

fn ctrl_down() -> bool {
    LCTRL_DOWN.load(Ordering::Relaxed) || RCTRL_DOWN.load(Ordering::Relaxed)
}
fn alt_down() -> bool {
    LALT_DOWN.load(Ordering::Relaxed) || RALT_DOWN.load(Ordering::Relaxed)
}
fn shift_down() -> bool {
    LSHIFT_DOWN.load(Ordering::Relaxed) || RSHIFT_DOWN.load(Ordering::Relaxed)
}
fn win_down() -> bool {
    LWIN_DOWN.load(Ordering::Relaxed) || RWIN_DOWN.load(Ordering::Relaxed)
}

unsafe extern "system" fn ll_keyboard_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code < 0 {
        return CallNextHookEx(None, code, wparam, lparam);
    }

    let kb = &*(lparam.0 as *const KBDLLHOOKSTRUCT);
    if kb.dwExtraInfo == INJECT_MAGIC {
        return CallNextHookEx(None, code, wparam, lparam);
    }

    let msg_id = wparam.0 as u32;
    let is_down = msg_id == WM_KEYDOWN || msg_id == WM_SYSKEYDOWN;
    let is_up = msg_id == WM_KEYUP || msg_id == WM_SYSKEYUP;
    let vk = kb.vkCode as u16;

    // Update modifier tracking
    if vk == VK_LCONTROL.0 {
        LCTRL_DOWN.store(is_down, Ordering::Relaxed);
    } else if vk == VK_RCONTROL.0 {
        RCTRL_DOWN.store(is_down, Ordering::Relaxed);
    } else if vk == VK_LMENU.0 {
        LALT_DOWN.store(is_down, Ordering::Relaxed);
    } else if vk == VK_RMENU.0 {
        RALT_DOWN.store(is_down, Ordering::Relaxed);
    } else if vk == VK_LSHIFT.0 {
        LSHIFT_DOWN.store(is_down, Ordering::Relaxed);
    } else if vk == VK_RSHIFT.0 {
        RSHIFT_DOWN.store(is_down, Ordering::Relaxed);
    } else if vk == VK_LWIN.0 {
        LWIN_DOWN.store(is_down, Ordering::Relaxed);
    } else if vk == VK_RWIN.0 {
        RWIN_DOWN.store(is_down, Ordering::Relaxed);
    }

    let is_alt_vk = vk == VK_LMENU.0 || vk == VK_RMENU.0;
    let is_win_vk = vk == VK_LWIN.0 || vk == VK_RWIN.0;

    if is_alt_vk && is_up {
        if !alt_down() {
            ALT_MASKED.store(false, Ordering::Relaxed);
            if SWITCHER_ACTIVE.swap(false, Ordering::AcqRel) {
                post_core(WM_APP_SWITCHER_COMMIT);
            }
        }
        return CallNextHookEx(None, code, wparam, lparam);
    }

    if is_win_vk {
        if is_down {
            if WIN_KEY_SPOTLIGHT.load(Ordering::Relaxed) && !alt_down() && !ctrl_down() && !shift_down() {
                WIN_BARE.store(true, Ordering::Relaxed);
            }
        } else if is_up {
            if !win_down() {
                WIN_MASKED.store(false, Ordering::Relaxed);
                if WIN_BARE.swap(false, Ordering::AcqRel) && WIN_KEY_SPOTLIGHT.load(Ordering::Relaxed) {
                    inject_dummy_key();
                    post_core(WM_APP_TOGGLE_SPOTLIGHT);
                }
            }
        }
        return CallNextHookEx(None, code, wparam, lparam);
    }

    if is_down {
        WIN_BARE.store(false, Ordering::Relaxed);
    }

    if is_down {
        // Volume keys: trigger notch HUD while letting Windows handle the key normally
        if vk == VK_VOLUME_UP.0 || vk == VK_VOLUME_DOWN.0 || vk == VK_VOLUME_MUTE.0 {
            post_core(WM_APP_NOTCH_VOLUME_HUD);
        }

        // Spotlight hotkey
        if vk == VK_SPACE.0 {
            let spot_match = match SPOTLIGHT_MOD.load(Ordering::Relaxed) {
                SPOTLIGHT_WIN_SPACE => win_down() && !alt_down() && !ctrl_down() && !shift_down(),
                SPOTLIGHT_CTRL_SPACE => ctrl_down() && !alt_down() && !win_down() && !shift_down(),
                _ => alt_down() && !ctrl_down() && !win_down() && !shift_down(),
            };
            if spot_match {
                if alt_down() && !ALT_MASKED.swap(true, Ordering::Relaxed) {
                    inject_dummy_key();
                }
                if win_down() && !WIN_MASKED.swap(true, Ordering::Relaxed) {
                    inject_dummy_key();
                }
                post_core(WM_APP_TOGGLE_SPOTLIGHT);
                return LRESULT(1);
            }
        }

        // Alt+Tab switcher
        let fs = tracker::is_foreground_fullscreen();
        if vk == VK_TAB.0
            && SWITCHER_ENABLED.load(Ordering::Relaxed)
            && !fs
            && alt_down()
            && !ctrl_down()
            && !win_down()
        {
            if !ALT_MASKED.swap(true, Ordering::Relaxed) {
                inject_dummy_key();
            }
            SWITCHER_ACTIVE.store(true, Ordering::Release);
            if shift_down() {
                post_core(WM_APP_SWITCHER_PREV);
            } else {
                post_core(WM_APP_SWITCHER_NEXT);
            }
            return LRESULT(1);
        }

        // Alt+` same-app window cycle
        if vk == VK_OEM_3.0 && !fs && alt_down() && !ctrl_down() && !win_down() {
            if !ALT_MASKED.swap(true, Ordering::Relaxed) {
                inject_dummy_key();
            }
            post_core(WM_APP_SWITCHER_SAME_APP_NEXT);
            return LRESULT(1);
        }

        // Switcher active commands (Esc / Q)
        if SWITCHER_ACTIVE.load(Ordering::Acquire) {
            if vk == VK_ESCAPE.0 {
                SWITCHER_ACTIVE.store(false, Ordering::Release);
                post_core(WM_APP_SWITCHER_CANCEL);
                return LRESULT(1);
            }
            if vk == b'Q' as u16 && !ctrl_down() && !shift_down() && !win_down() {
                post_core(WM_APP_SWITCHER_QUIT_SELECTED);
                return LRESULT(1);
            }
        }
    }

    CallNextHookEx(None, code, wparam, lparam)
}
