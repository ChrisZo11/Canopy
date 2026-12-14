use crate::taskbar;
use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use windows::core::PWSTR;
use windows::Win32::Foundation::CloseHandle;
use windows::Win32::System::Threading::{
    CreateProcessW, GetCurrentProcessId, OpenProcess, WaitForSingleObject, CREATE_NO_WINDOW,
    DETACHED_PROCESS, INFINITE, PROCESS_INFORMATION, PROCESS_SYNCHRONIZE, STARTUPINFOW,
};

pub fn run_watchdog(pid: u32) {
    unsafe {
        if let Ok(handle) = OpenProcess(PROCESS_SYNCHRONIZE, false, pid) {
            let _ = WaitForSingleObject(handle, INFINITE);
            let _ = CloseHandle(handle);
        }
    }
    let restored = taskbar::restore_from_runtime_file();
    log::info!("Watchdog exiting (pid {pid} ended, restored={restored})");
}

pub fn spawn_self_watchdog() {
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let pid = unsafe { GetCurrentProcessId() };
    let cmd = format!("\"{}\" --watchdog {}", exe.display(), pid);
    let mut wide: Vec<u16> = OsStr::new(&cmd).encode_wide().chain(Some(0)).collect();

    let si = STARTUPINFOW {
        cb: std::mem::size_of::<STARTUPINFOW>() as u32,
        ..Default::default()
    };
    let mut pi = PROCESS_INFORMATION::default();

    unsafe {
        if CreateProcessW(
            None,
            PWSTR(wide.as_mut_ptr()),
            None,
            None,
            false,
            CREATE_NO_WINDOW | DETACHED_PROCESS,
            None,
            None,
            &si,
            &mut pi,
        )
        .is_ok()
        {
            let _ = CloseHandle(pi.hThread);
            let _ = CloseHandle(pi.hProcess);
            log::info!("Spawned watchdog for pid {pid}");
        } else {
            log::warn!("Failed to spawn watchdog");
        }
    }
}
