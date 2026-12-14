use crate::taskbar;
use windows::Win32::Foundation::BOOL;
use windows::Win32::System::Console::SetConsoleCtrlHandler;
use windows::Win32::System::Diagnostics::Debug::{
    SetUnhandledExceptionFilter, EXCEPTION_CONTINUE_SEARCH, EXCEPTION_POINTERS,
};

unsafe extern "system" fn unhandled_filter(_info: *const EXCEPTION_POINTERS) -> i32 {
    taskbar::emergency_restore();
    EXCEPTION_CONTINUE_SEARCH
}

unsafe extern "system" fn console_ctrl_handler(_ctrl_type: u32) -> BOOL {
    taskbar::emergency_restore();
    BOOL(0)
}

pub fn install() {
    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        taskbar::emergency_restore();
        log::error!("PANIC: {info}");
        prev(info);
    }));

    unsafe {
        SetUnhandledExceptionFilter(Some(unhandled_filter));
        let _ = SetConsoleCtrlHandler(Some(console_ctrl_handler), true);
    }
}
