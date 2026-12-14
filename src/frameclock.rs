use crate::msg::WM_APP_FRAME;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::thread;
use std::time::Duration;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::Graphics::Dwm::DwmFlush;
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

static ANIMATING: AtomicBool = AtomicBool::new(false);
static FRAME_CONSUMED: AtomicBool = AtomicBool::new(true);
static TARGET_HWND: AtomicIsize = AtomicIsize::new(0);
static STOP: AtomicBool = AtomicBool::new(false);

pub fn start(core_hwnd: HWND) {
    TARGET_HWND.store(core_hwnd.0 as isize, Ordering::SeqCst);
    STOP.store(false, Ordering::SeqCst);

    thread::Builder::new()
        .name("frameclock".into())
        .spawn(|| {
            while !STOP.load(Ordering::Acquire) {
                if !ANIMATING.load(Ordering::Acquire) {
                    thread::sleep(Duration::from_millis(8));
                    continue;
                }
                unsafe {
                    let _ = DwmFlush();
                }
                if !ANIMATING.load(Ordering::Acquire) {
                    continue;
                }
                if FRAME_CONSUMED.swap(false, Ordering::AcqRel) {
                    let raw = TARGET_HWND.load(Ordering::Acquire);
                    if raw != 0 {
                        let hwnd = HWND(raw as *mut core::ffi::c_void);
                        unsafe {
                            if PostMessageW(hwnd, WM_APP_FRAME, WPARAM(0), LPARAM(0)).is_err() {
                                FRAME_CONSUMED.store(true, Ordering::Release);
                            }
                        }
                    } else {
                        FRAME_CONSUMED.store(true, Ordering::Release);
                    }
                }
            }
        })
        .ok();
}

pub fn set_animating(active: bool) {
    ANIMATING.store(active, Ordering::Release);
}

pub fn mark_consumed() {
    FRAME_CONSUMED.store(true, Ordering::Release);
}

pub fn stop() {
    ANIMATING.store(false, Ordering::Release);
    STOP.store(true, Ordering::Release);
}
