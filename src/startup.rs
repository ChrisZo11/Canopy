use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, WIN32_ERROR};
use windows::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
    HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_OPTION_NON_VOLATILE, REG_SZ, REG_VALUE_TYPE,
};

const RUN_SUBKEY: PCWSTR = w!(r"Software\Microsoft\Windows\CurrentVersion\Run");
const VALUE_NAME: PCWSTR = w!("Canopy");
const LEGACY_VALUE_NAME: PCWSTR = w!("MacShell");

/// Formats the Windows Run registry command so login launches the desktop shell silently.
pub fn format_startup_command(exe_path: &Path) -> String {
    format!("\"{}\" --shell", exe_path.display())
}

/// Returns `true` if Canopy is registered in `HKCU\...\Run`.
pub fn is_enabled() -> bool {
    unsafe {
        let mut hkey = HKEY::default();
        if RegOpenKeyExW(HKEY_CURRENT_USER, RUN_SUBKEY, 0, KEY_READ, &mut hkey).is_err() {
            return false;
        }
        let mut typ = REG_VALUE_TYPE::default();
        let mut size: u32 = 0;
        let probe = RegQueryValueExW(hkey, VALUE_NAME, None, Some(&mut typ), None, Some(&mut size));
        if probe.is_err() || typ != REG_SZ || size == 0 {
            let _ = RegCloseKey(hkey);
            return false;
        }
        let mut buf = vec![0u16; (size as usize).div_ceil(2)];
        let mut actual_bytes = (buf.len() * 2) as u32;
        let res = RegQueryValueExW(
            hkey,
            VALUE_NAME,
            None,
            Some(&mut typ),
            Some(buf.as_mut_ptr() as *mut u8),
            Some(&mut actual_bytes),
        );
        let _ = RegCloseKey(hkey);
        if res.is_err() || typ != REG_SZ {
            return false;
        }
        let len_u16 = (actual_bytes as usize / 2).min(buf.len());
        let nul = buf[..len_u16]
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(len_u16);
        let text = String::from_utf16_lossy(&buf[..nul]);
        !text.trim().is_empty()
    }
}

/// Enables or disables running Canopy at Windows sign-in (`HKCU\...\Run`).
pub fn set_enabled(enable: bool) -> Result<(), String> {
    unsafe {
        let mut hkey = HKEY::default();
        let res = RegCreateKeyExW(
            HKEY_CURRENT_USER,
            RUN_SUBKEY,
            0,
            None,
            REG_OPTION_NON_VOLATILE,
            KEY_WRITE | KEY_READ,
            None,
            &mut hkey,
            None,
        );
        if res.is_err() {
            return Err(format!("Failed to open Run key: {:?}", res));
        }

        let result = if enable {
            match std::env::current_exe() {
                Ok(exe) => {
                    let cmd = format_startup_command(&exe);
                    let wide: Vec<u16> = OsStr::new(&cmd).encode_wide().chain(Some(0)).collect();
                    let bytes = std::slice::from_raw_parts(wide.as_ptr() as *const u8, wide.len() * 2);
                    let set_res = RegSetValueExW(hkey, VALUE_NAME, 0, REG_SZ, Some(bytes));
                    if set_res.is_ok() {
                        let _ = RegDeleteValueW(hkey, LEGACY_VALUE_NAME);
                        Ok(())
                    } else {
                        Err(format!("Failed to write startup entry: {:?}", set_res))
                    }
                }
                Err(e) => Err(format!("Unable to locate executable: {e}")),
            }
        } else {
            let del_res = RegDeleteValueW(hkey, VALUE_NAME);
            let _ = RegDeleteValueW(hkey, LEGACY_VALUE_NAME);
            if del_res.is_ok() || del_res == WIN32_ERROR(ERROR_FILE_NOT_FOUND.0) {
                Ok(())
            } else {
                Err(format!("Failed to remove startup entry: {:?}", del_res))
            }
        };

        let _ = RegCloseKey(hkey);
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn format_startup_command_quotes_paths_with_spaces() {
        let p = PathBuf::from(r"C:\Program Files\Canopy App\canopy.exe");
        assert_eq!(
            format_startup_command(&p),
            r#""C:\Program Files\Canopy App\canopy.exe" --shell"#
        );
    }

    #[test]
    fn is_enabled_read_only_does_not_panic() {
        let _ = is_enabled();
    }
}
