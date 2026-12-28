use crate::taskbar;
use std::os::windows::process::CommandExt;
use std::process::Command;
use windows::Win32::Foundation::CloseHandle;
use windows::Win32::System::Threading::{
    GetCurrentProcessId, OpenProcess, WaitForSingleObject, CREATE_NO_WINDOW, DETACHED_PROCESS,
    INFINITE, PROCESS_SYNCHRONIZE,
};

pub fn run_watchdog(pid: u32) {
    unsafe {
        if let Ok(handle) = OpenProcess(PROCESS_SYNCHRONIZE, false, pid) {
            let _ = WaitForSingleObject(handle, INFINITE);
            let _ = CloseHandle(handle);
        }
    }
    let restored = taskbar::restore_from_runtime_file_for_pid(pid);
    log::info!("Watchdog exiting (pid {pid} ended, restored={restored})");
}

pub fn spawn_self_watchdog() {
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let pid = unsafe { GetCurrentProcessId() };
    match Command::new(&exe)
        .arg("--watchdog")
        .arg(pid.to_string())
        .creation_flags((CREATE_NO_WINDOW | DETACHED_PROCESS).0)
        .spawn()
    {
        Ok(_) => log::info!("Spawned watchdog for pid {pid}"),
        Err(e) => log::warn!("Failed to spawn watchdog: {e}"),
    }
}
