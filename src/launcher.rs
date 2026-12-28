use std::ffi::{OsStr, OsString};
use std::os::windows::ffi::OsStrExt;
use std::thread;
use windows::core::{w, Interface, Result, BSTR, PCWSTR, VARIANT};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, IServiceProvider, CLSCTX_LOCAL_SERVER,
    COINIT_APARTMENTTHREADED,
};
use windows::Win32::UI::Shell::{
    IShellBrowser, IShellDispatch2, IShellFolderViewDual, IShellView, IShellWindows,
    SID_STopLevelBrowser, ShellExecuteW, ShellWindows, SVGIO_BACKGROUND, SWC_DESKTOP,
    SWFO_NEEDDISPATCH,
};
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

/// Opens a file, folder, `shell:` target, or URI asynchronously via Explorer COM,
/// falling back to `ShellExecuteW` if Explorer delegation fails.
pub fn open(target: impl AsRef<OsStr>) {
    open_with_args(target.as_ref(), None);
}

/// Opens `target` with one or more file paths properly quoted as command-line arguments.
pub fn open_with_files(target: impl AsRef<OsStr>, files: &[String]) {
    if files.is_empty() {
        open(target);
        return;
    }
    let args = format_file_args(files);
    open_with_args(target.as_ref(), Some(OsStr::new(&args)));
}

/// Opens `target` with a pre-formatted Windows command-line argument string.
pub fn open_with_raw_args(target: impl AsRef<OsStr>, raw_args: &str) {
    let args = (!raw_args.trim().is_empty()).then(|| OsStr::new(raw_args));
    open_with_args(target.as_ref(), args);
}

/// Formats file paths using Windows `CommandLineToArgvW` quoting rules.
pub(crate) fn format_file_args(files: &[String]) -> String {
    let mut parts = Vec::with_capacity(files.len());
    for file in files {
        let mut out = String::with_capacity(file.len() + 2);
        out.push('"');
        let mut backslashes = 0usize;
        for ch in file.chars() {
            if ch == '\\' {
                backslashes += 1;
            } else if ch == '"' {
                for _ in 0..backslashes * 2 + 1 {
                    out.push('\\');
                }
                out.push('"');
                backslashes = 0;
            } else {
                for _ in 0..backslashes {
                    out.push('\\');
                }
                out.push(ch);
                backslashes = 0;
            }
        }
        // Double trailing backslashes so they do not escape the closing quote.
        for _ in 0..backslashes * 2 {
            out.push('\\');
        }
        out.push('"');
        parts.push(out);
    }
    parts.join(" ")
}

/// Reveals the given file or directory in Windows Explorer (`explorer.exe /select,"<path>"`).
pub fn reveal_in_explorer(path: impl AsRef<OsStr>) {
    let mut arg = OsString::from("/select,\"");
    arg.push(path);
    arg.push("\"");
    open_with_args(OsStr::new("explorer.exe"), Some(arg.as_os_str()));
}

fn to_wide_z(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain(Some(0)).collect()
}

fn open_with_args(target: &OsStr, args: Option<&OsStr>) {
    let target_w = to_wide_z(target);
    let args_w = args.map(to_wide_z);
    if let Err(e) = thread::Builder::new()
        .name("launcher".into())
        .spawn(move || {
            let _com_guard = ComApartmentGuard::init();
            if let Err(e) = try_explorer_shell_execute(&target_w, args_w.as_deref()) {
                log::warn!("Explorer ShellExecute failed ({e}); falling back to ShellExecuteW");
                fallback_shell_execute(&target_w, args_w.as_deref());
            }
        })
    {
        log::warn!("Failed to spawn launcher thread: {e}");
    }
}

struct ComApartmentGuard {
    initialized: bool,
}

impl ComApartmentGuard {
    fn init() -> Self {
        let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        Self {
            initialized: hr.is_ok(),
        }
    }
}

impl Drop for ComApartmentGuard {
    fn drop(&mut self) {
        if self.initialized {
            unsafe {
                CoUninitialize();
            }
        }
    }
}

fn try_explorer_shell_execute(target_w: &[u16], args_w: Option<&[u16]>) -> Result<()> {
    unsafe {
        let shell_windows: IShellWindows =
            CoCreateInstance(&ShellWindows, None, CLSCTX_LOCAL_SERVER)?;
        let empty = VARIANT::default();
        let mut hwnd: i32 = 0;
        let disp =
            shell_windows.FindWindowSW(&empty, &empty, SWC_DESKTOP, &mut hwnd, SWFO_NEEDDISPATCH)?;
        let sp: IServiceProvider = disp.cast()?;
        let browser: IShellBrowser = sp.QueryService(&SID_STopLevelBrowser)?;
        let view: IShellView = browser.QueryActiveShellView()?;
        let folder_view: IShellFolderViewDual = view.GetItemObject(SVGIO_BACKGROUND)?;
        let app_disp = folder_view.Application()?;
        let shell_disp: IShellDispatch2 = app_disp.cast()?;

        let target_bstr = BSTR::from_wide(&target_w[..target_w.len().saturating_sub(1)])?;
        let args_var = match args_w {
            Some(a) => VARIANT::from(BSTR::from_wide(&a[..a.len().saturating_sub(1)])?),
            None => VARIANT::default(),
        };
        let dir_var = VARIANT::default();
        let verb_var = VARIANT::from(BSTR::from("open"));
        let show_var = VARIANT::from(SW_SHOWNORMAL.0);

        shell_disp.ShellExecute(&target_bstr, &args_var, &dir_var, &verb_var, &show_var)?;
        Ok(())
    }
}

fn fallback_shell_execute(target_w: &[u16], args_w: Option<&[u16]>) {
    let args_pcwstr = args_w
        .map(|v| PCWSTR(v.as_ptr()))
        .unwrap_or(PCWSTR::null());

    let hinst = unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            PCWSTR(target_w.as_ptr()),
            args_pcwstr,
            None,
            SW_SHOWNORMAL,
        )
    };
    if (hinst.0 as isize) <= 32 {
        log::warn!("ShellExecuteW failed with code {}", hinst.0 as isize);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_file_args_quotes_spaces_multiple_and_trailing_backslash() {
        assert_eq!(format_file_args(&[]), "");
        assert_eq!(
            format_file_args(&[r"C:\My Docs\note.txt".to_string()]),
            r#""C:\My Docs\note.txt""#
        );
        assert_eq!(
            format_file_args(&[
                r"C:\a b\one.png".to_string(),
                r"D:\folder with space\".to_string(),
            ]),
            r#""C:\a b\one.png" "D:\folder with space\\""#
        );
    }
}
