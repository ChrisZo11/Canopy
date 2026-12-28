use crate::config;
use crate::msg::WM_APP_QUIT;
use serde::{Deserialize, Serialize};
use std::ffi::{c_void, OsStr};
use std::fs;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use windows::core::{s, w, PCWSTR};
use windows::Win32::Foundation::{FreeLibrary, HANDLE, HINSTANCE, HWND, LPARAM, WPARAM};
use windows::Win32::Networking::WinHttp::{
    WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest, WinHttpQueryDataAvailable,
    WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse, WinHttpSendRequest,
    WinHttpSetOption, WinHttpSetTimeouts, WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
    WINHTTP_ACCESS_TYPE_DEFAULT_PROXY, WINHTTP_FLAG_SECURE, WINHTTP_OPTION_REDIRECT_POLICY,
    WINHTTP_OPTION_REDIRECT_POLICY_DISALLOW_HTTPS_TO_HTTP, WINHTTP_QUERY_CONTENT_LENGTH,
    WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_STATUS_CODE,
};
use windows::Win32::System::LibraryLoader::{
    GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32,
};
use windows::Win32::System::Registry::{
    RegCloseKey, RegOpenKeyExW, RegSetValueExW, HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE, REG_SZ,
};
use windows::Win32::System::Threading::{CREATE_NO_WINDOW, DETACHED_PROCESS};
use windows::Win32::UI::WindowsAndMessaging::{
    MessageBoxW, PostMessageW, IDYES, MB_ICONERROR, MB_ICONINFORMATION, MB_OK, MB_YESNO, WM_CLOSE,
};

pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");
const LATEST_RELEASE_URL: &str = "https://api.github.com/repos/ChrisZo11/Canopy/releases/latest";
pub const RELEASES_PAGE_URL: &str = "https://github.com/ChrisZo11/Canopy/releases";

const CHECK_COOLDOWN_SECS: u64 = 6 * 3600;
const MAX_API_BYTES: usize = 2 * 1024 * 1024;
const MAX_EXE_BYTES: usize = 64 * 1024 * 1024;
const MIN_EXE_BYTES: usize = 64 * 1024;

const UNINSTALL_REG_SUBKEY: PCWSTR = w!(
    r"Software\Microsoft\Windows\CurrentVersion\Uninstall\{7C4B9E21-5F8A-4D3C-A1E6-8B2F0C94D7A3}_is1"
);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseInfo {
    pub version: String,
    pub tag: String,
    pub html_url: String,
    pub exe_url: String,
    pub exe_size: Option<u64>,
    pub checksums_url: Option<String>,
    pub notes: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateStatus {
    Idle,
    Checking,
    UpToDate,
    Available(ReleaseInfo),
    Downloading {
        version: String,
        downloaded: u64,
        total: Option<u64>,
    },
    Verifying {
        version: String,
    },
    Installing {
        version: String,
    },
    Restarting {
        version: String,
    },
    Error(String),
}

static STATUS: OnceLock<Mutex<UpdateStatus>> = OnceLock::new();
static BUSY: AtomicBool = AtomicBool::new(false);
static SHOULD_EXIT_AFTER_UPDATE: AtomicBool = AtomicBool::new(false);

fn status_lock() -> &'static Mutex<UpdateStatus> {
    STATUS.get_or_init(|| Mutex::new(UpdateStatus::Idle))
}

fn set_status(st: UpdateStatus) {
    if let Ok(mut guard) = status_lock().lock() {
        *guard = st;
    }
}

pub fn current_status() -> UpdateStatus {
    status_lock()
        .lock()
        .map(|g| g.clone())
        .unwrap_or(UpdateStatus::Idle)
}

pub fn available_version() -> Option<String> {
    match current_status() {
        UpdateStatus::Available(rel) => Some(rel.version),
        _ => None,
    }
}

pub fn should_exit_after_update() -> bool {
    SHOULD_EXIT_AFTER_UPDATE.load(Ordering::Acquire)
}

// ---------------------------------------------------------------------------
// Public lifecycle entry points
// ---------------------------------------------------------------------------

/// Removes leftover `canopy.exe.old*` backup binaries and staged update files.
pub fn cleanup_old_binaries() {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            if let Ok(entries) = fs::read_dir(dir) {
                for entry in entries.flatten() {
                    let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
                    if name.starts_with("canopy.exe.old") {
                        let _ = fs::remove_file(entry.path());
                    }
                }
            }
        }
    }

    let updates_dir = config::app_data_dir().join("updates");
    if let Ok(entries) = fs::read_dir(&updates_dir) {
        for entry in entries.flatten() {
            let _ = fs::remove_file(entry.path());
        }
    }
}

/// Checks GitHub Releases for a newer Canopy release on a background thread.
///
/// When `force` is `false`, respects the 6-hour persisted check cooldown and
/// keeps transient network errors silent (resetting status to `Idle`).
pub fn check_now(
    force: bool,
    auto_install: bool,
    relaunch_launcher: bool,
    notify_hwnd: Option<isize>,
) {
    if !force && !should_auto_check() {
        return;
    }
    if BUSY
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return;
    }

    set_status(UpdateStatus::Checking);
    if let Err(e) = thread::Builder::new()
        .name("canopy-update-check".into())
        .spawn(move || {
            let _guard = BusyGuard;
            match fetch_latest_release() {
                Ok(Some(rel)) => {
                    record_check_now();
                    if is_newer_version(CURRENT_VERSION, &rel.version) {
                        log::info!(
                            "Update available: v{} (current v{})",
                            rel.version,
                            CURRENT_VERSION
                        );
                        set_status(UpdateStatus::Available(rel.clone()));
                        if auto_install {
                            download_and_apply_blocking(rel, relaunch_launcher, notify_hwnd);
                        }
                    } else {
                        log::info!("Canopy v{} is up to date (latest v{})", CURRENT_VERSION, rel.version);
                        set_status(UpdateStatus::UpToDate);
                    }
                }
                Ok(None) => {
                    record_check_now();
                    log::info!("Canopy v{CURRENT_VERSION} is up to date (no published release yet)");
                    set_status(UpdateStatus::UpToDate);
                }
                Err(err) => {
                    if force {
                        log::warn!("Manual update check failed: {err}");
                        set_status(UpdateStatus::Error(err));
                    } else {
                        log::warn!("Background update check skipped: {err}");
                        set_status(UpdateStatus::Idle);
                    }
                }
            }
        })
    {
        BUSY.store(false, Ordering::Release);
        if force {
            set_status(UpdateStatus::Error(format!("Failed to start update check: {e}")));
        } else {
            set_status(UpdateStatus::Idle);
        }
    }
}

/// Downloads, verifies, and applies the currently available update on a background thread.
pub fn start_install(relaunch_launcher: bool, notify_hwnd: Option<isize>) {
    let rel = match current_status() {
        UpdateStatus::Available(r) => r,
        _ => return,
    };
    if BUSY
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return;
    }

    if let Err(e) = thread::Builder::new()
        .name("canopy-update-install".into())
        .spawn(move || {
            let _guard = BusyGuard;
            download_and_apply_blocking(rel, relaunch_launcher, notify_hwnd);
        })
    {
        BUSY.store(false, Ordering::Release);
        set_status(UpdateStatus::Error(format!("Failed to start update install: {e}")));
    }
}

struct BusyGuard;

impl Drop for BusyGuard {
    fn drop(&mut self) {
        BUSY.store(false, Ordering::Release);
    }
}

enum HttpError {
    NotFound,
    Other(String),
}

impl HttpError {
    fn into_message(self) -> String {
        match self {
            HttpError::NotFound => "No published release found yet".to_string(),
            HttpError::Other(msg) => msg,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum DialogKind {
    Info,
    AskUpdate,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CheckDialogContent {
    pub heading: String,
    pub body: String,
    pub kind: DialogKind,
}

pub(crate) fn check_dialog_content(status: &UpdateStatus) -> Option<CheckDialogContent> {
    match status {
        UpdateStatus::UpToDate => Some(CheckDialogContent {
            heading: "No Updates".to_string(),
            body: "You are running the latest version".to_string(),
            kind: DialogKind::Info,
        }),
        UpdateStatus::Available(rel) => Some(CheckDialogContent {
            heading: format!("Canopy v{} is available", rel.version),
            body: "Would you like to download and install this update now?".to_string(),
            kind: DialogKind::AskUpdate,
        }),
        UpdateStatus::Error(err) => Some(CheckDialogContent {
            heading: "Update Check Failed".to_string(),
            body: err.clone(),
            kind: DialogKind::Error,
        }),
        _ => None,
    }
}

/// Shows a native Windows TaskDialog (falling back to `MessageBoxW`) for a completed
/// manual update check. Returns `true` only when an update is available and the user clicked Yes.
pub fn show_check_result_dialog(owner: HWND, status: &UpdateStatus) -> bool {
    let Some(content) = check_dialog_content(status) else {
        return false;
    };

    type TaskDialogFn = unsafe extern "system" fn(
        HWND,
        HINSTANCE,
        PCWSTR,
        PCWSTR,
        PCWSTR,
        i32,
        PCWSTR,
        *mut i32,
    ) -> i32;

    const TDCBF_OK_BUTTON: i32 = 0x0001;
    const TDCBF_YES_BUTTON: i32 = 0x0002;
    const TDCBF_NO_BUTTON: i32 = 0x0004;
    const TD_ERROR_ICON: PCWSTR = PCWSTR((-2i16 as u16) as usize as *const u16);
    const TD_INFORMATION_ICON: PCWSTR = PCWSTR((-3i16 as u16) as usize as *const u16);

    let (buttons, icon, mb_flags) = match content.kind {
        DialogKind::Info => (TDCBF_OK_BUTTON, TD_INFORMATION_ICON, MB_OK | MB_ICONINFORMATION),
        DialogKind::AskUpdate => (
            TDCBF_YES_BUTTON | TDCBF_NO_BUTTON,
            TD_INFORMATION_ICON,
            MB_YESNO | MB_ICONINFORMATION,
        ),
        DialogKind::Error => (TDCBF_OK_BUTTON, TD_ERROR_ICON, MB_OK | MB_ICONERROR),
    };

    let heading_w = to_wide_z(&content.heading);
    let body_w = to_wide_z(&content.body);

    // Load TaskDialog dynamically so test binaries without the ComCtl32 v6 manifest still launch.
    let task_dialog_result = unsafe {
        LoadLibraryExW(w!("comctl32.dll"), HANDLE::default(), LOAD_LIBRARY_SEARCH_SYSTEM32)
            .ok()
            .and_then(|hmod| {
            let proc = GetProcAddress(hmod, s!("TaskDialog"));
            let res = proc.map(|func| {
                let td: TaskDialogFn = std::mem::transmute(func);
                let mut pressed: i32 = 0;
                let hr = td(
                    owner,
                    HINSTANCE::default(),
                    w!("Canopy"),
                    PCWSTR(heading_w.as_ptr()),
                    PCWSTR(body_w.as_ptr()),
                    buttons,
                    icon,
                    &mut pressed,
                );
                (hr, pressed)
            });
            let _ = FreeLibrary(hmod);
            res
        })
    };

    if let Some((hr, pressed)) = task_dialog_result {
        if hr >= 0 {
            return content.kind == DialogKind::AskUpdate && pressed == IDYES.0;
        }
    }

    let combined = format!("{}\n\n{}", content.heading, content.body);
    let combined_w = to_wide_z(&combined);
    let resp = unsafe {
        MessageBoxW(owner, PCWSTR(combined_w.as_ptr()), w!("Canopy"), mb_flags)
    };
    content.kind == DialogKind::AskUpdate && resp == IDYES
}

fn fetch_latest_release() -> Result<Option<ReleaseInfo>, String> {
    match http_get_bytes(LATEST_RELEASE_URL, MAX_API_BYTES, |_, _| {}) {
        Ok(bytes) => {
            let text = String::from_utf8(bytes)
                .map_err(|_| "GitHub API returned invalid UTF-8 response".to_string())?;
            parse_github_release(&text).map(Some)
        }
        Err(HttpError::NotFound) => Ok(None),
        Err(err) => Err(err.into_message()),
    }
}

fn download_and_apply_blocking(
    rel: ReleaseInfo,
    relaunch_launcher: bool,
    notify_hwnd: Option<isize>,
) {
    let version = rel.version.clone();
    set_status(UpdateStatus::Downloading {
        version: version.clone(),
        downloaded: 0,
        total: rel.exe_size,
    });

    let mut last_reported_bytes: u64 = 0;
    let mut last_reported_at = Instant::now();
    let exe_bytes = match http_get_bytes(&rel.exe_url, MAX_EXE_BYTES, |downloaded, total| {
        let now = Instant::now();
        if downloaded.saturating_sub(last_reported_bytes) >= 64 * 1024
            || now.duration_since(last_reported_at) >= Duration::from_millis(150)
        {
            last_reported_bytes = downloaded;
            last_reported_at = now;
            set_status(UpdateStatus::Downloading {
                version: version.clone(),
                downloaded,
                total: total.or(rel.exe_size),
            });
        }
    }) {
        Ok(b) => b,
        Err(e) => {
            let msg = e.into_message();
            log::warn!("Update download failed: {msg}");
            set_status(UpdateStatus::Error(format!("Download failed: {msg}")));
            return;
        }
    };

    set_status(UpdateStatus::Verifying {
        version: version.clone(),
    });

    if exe_bytes.len() < MIN_EXE_BYTES || !exe_bytes.starts_with(b"MZ") {
        set_status(UpdateStatus::Error(
            "Downloaded file is not a valid Windows executable".to_string(),
        ));
        return;
    }

    let Some(ref cs_url) = rel.checksums_url else {
        set_status(UpdateStatus::Error(
            "Release is missing SHA256SUMS.txt — update aborted".to_string(),
        ));
        return;
    };
    let cs_bytes = match http_get_bytes(cs_url, MAX_API_BYTES, |_, _| {}) {
        Ok(b) => b,
        Err(e) => {
            set_status(UpdateStatus::Error(format!(
                "Failed to download SHA256SUMS.txt: {}",
                e.into_message()
            )));
            return;
        }
    };
    let cs_text = String::from_utf8_lossy(&cs_bytes);
    let Some(expected_hash) = parse_sha256sums(&cs_text, "canopy.exe") else {
        set_status(UpdateStatus::Error(
            "SHA256SUMS.txt is missing an entry for canopy.exe — update aborted".to_string(),
        ));
        return;
    };
    let actual_hash = sha256_hex(&exe_bytes);
    if actual_hash != expected_hash {
        log::error!(
            "SHA-256 mismatch for canopy.exe: expected {expected_hash}, got {actual_hash}"
        );
        set_status(UpdateStatus::Error(
            "SHA-256 checksum mismatch — update aborted".to_string(),
        ));
        return;
    }
    log::info!("Verified SHA-256 checksum for v{version}: {actual_hash}");

    let updates_dir = config::app_data_dir().join("updates");
    if let Err(e) = fs::create_dir_all(&updates_dir) {
        set_status(UpdateStatus::Error(format!(
            "Failed to create staging folder: {e}"
        )));
        return;
    }
    let staged_path = updates_dir.join(format!("canopy-{version}.exe"));
    if let Err(e) = fs::write(&staged_path, &exe_bytes) {
        set_status(UpdateStatus::Error(format!(
            "Failed to write staged update: {e}"
        )));
        return;
    }

    set_status(UpdateStatus::Installing {
        version: version.clone(),
    });

    let was_shell_running = crate::launcher_ui::is_shell_running();
    if relaunch_launcher && was_shell_running {
        crate::launcher_ui::stop_shell();
        let deadline = Instant::now() + Duration::from_millis(4500);
        while crate::launcher_ui::is_shell_running() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(100));
        }
    } else if !relaunch_launcher {
        crate::taskbar::emergency_restore();
    }

    let exe_path = match std::env::current_exe() {
        Ok(p) => p,
        Err(e) => {
            let _ = fs::remove_file(&staged_path);
            set_status(UpdateStatus::Error(format!(
                "Cannot locate current executable: {e}"
            )));
            return;
        }
    };

    if let Err(err) = swap_executable(&exe_path, &staged_path) {
        let _ = fs::remove_file(&staged_path);
        set_status(UpdateStatus::Error(err));
        return;
    }
    let _ = fs::remove_file(&staged_path);

    update_uninstall_display_version(&version);

    set_status(UpdateStatus::Restarting {
        version: version.clone(),
    });

    let my_pid = std::process::id().to_string();
    let mut spawn_ok = true;
    if was_shell_running {
        if let Err(e) = Command::new(&exe_path)
            .args(["--shell", "--wait-pid", &my_pid])
            .creation_flags((CREATE_NO_WINDOW | DETACHED_PROCESS).0)
            .spawn()
        {
            log::error!("Failed to relaunch updated Canopy shell: {e}");
            spawn_ok = false;
        }
    }
    if relaunch_launcher {
        if let Err(e) = Command::new(&exe_path)
            .args(["--launcher", "--wait-pid", &my_pid])
            .creation_flags((CREATE_NO_WINDOW | DETACHED_PROCESS).0)
            .spawn()
        {
            log::error!("Failed to relaunch updated Canopy launcher: {e}");
            spawn_ok = false;
        }
    }

    if !spawn_ok {
        set_status(UpdateStatus::Error(
            "Updated binary installed, but relaunch failed".to_string(),
        ));
        return;
    }

    SHOULD_EXIT_AFTER_UPDATE.store(true, Ordering::Release);
    if let Some(raw_hwnd) = notify_hwnd {
        let hwnd = HWND(raw_hwnd as *mut c_void);
        let msg = if relaunch_launcher {
            WM_CLOSE
        } else {
            WM_APP_QUIT
        };
        unsafe {
            let _ = PostMessageW(hwnd, msg, WPARAM(0), LPARAM(0));
        }
    }
}

fn swap_executable(exe_path: &Path, staged_path: &Path) -> Result<(), String> {
    let dir = exe_path
        .parent()
        .ok_or_else(|| "Current executable has no parent directory".to_string())?;
    let mut backup_path = dir.join("canopy.exe.old");
    if backup_path.exists() && fs::remove_file(&backup_path).is_err() {
        backup_path = dir.join(format!("canopy.exe.old.{}", std::process::id()));
    }

    if let Err(e) = fs::rename(exe_path, &backup_path) {
        if e.kind() == std::io::ErrorKind::PermissionDenied {
            return Err(
                "Cannot write to Canopy folder — download installer from GitHub".to_string(),
            );
        }
        return Err(format!("Failed to stage old executable: {e}"));
    }

    if let Err(e) = fs::copy(staged_path, exe_path) {
        let _ = fs::rename(&backup_path, exe_path);
        if e.kind() == std::io::ErrorKind::PermissionDenied {
            return Err(
                "Cannot write to Canopy folder — download installer from GitHub".to_string(),
            );
        }
        return Err(format!("Failed to write updated executable: {e}"));
    }

    Ok(())
}

fn update_uninstall_display_version(version: &str) {
    unsafe {
        let mut hkey = HKEY::default();
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            UNINSTALL_REG_SUBKEY,
            0,
            KEY_SET_VALUE,
            &mut hkey,
        )
        .is_err()
        {
            return;
        }
        let wide: Vec<u16> = OsStr::new(version).encode_wide().chain(Some(0)).collect();
        let bytes = std::slice::from_raw_parts(wide.as_ptr() as *const u8, wide.len() * 2);
        let _ = RegSetValueExW(hkey, w!("DisplayVersion"), 0, REG_SZ, Some(bytes));
        let _ = RegCloseKey(hkey);
    }
}

// ---------------------------------------------------------------------------
// Cooldown persistence (%APPDATA%\Canopy\update_state.json)
// ---------------------------------------------------------------------------

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct UpdateStateFile {
    last_check_unix: u64,
}

fn update_state_path() -> PathBuf {
    config::app_data_dir().join("update_state.json")
}

fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn should_auto_check() -> bool {
    let path = update_state_path();
    let Ok(text) = fs::read_to_string(&path) else {
        return true;
    };
    let Ok(parsed) = serde_json::from_str::<UpdateStateFile>(&text) else {
        return true;
    };
    now_unix_secs() >= parsed.last_check_unix.saturating_add(CHECK_COOLDOWN_SECS)
}

fn record_check_now() {
    let dir = config::app_data_dir();
    let _ = fs::create_dir_all(&dir);
    let state = UpdateStateFile {
        last_check_unix: now_unix_secs(),
    };
    if let Ok(json) = serde_json::to_string_pretty(&state) {
        let _ = fs::write(update_state_path(), json);
    }
}

// ---------------------------------------------------------------------------
// WinHTTP HTTPS client
// ---------------------------------------------------------------------------

struct WinHttpHandle(*mut c_void);

impl Drop for WinHttpHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                let _ = WinHttpCloseHandle(self.0);
            }
        }
    }
}

fn to_wide_z(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(Some(0)).collect()
}

fn http_get_bytes<F>(url: &str, max_bytes: usize, mut on_progress: F) -> Result<Vec<u8>, HttpError>
where
    F: FnMut(u64, Option<u64>),
{
    let (host, port, path) = parse_https_url(url).map_err(HttpError::Other)?;
    let ua = format!("Canopy/{CURRENT_VERSION}");
    let ua_w = to_wide_z(&ua);
    let host_w = to_wide_z(&host);
    let path_w = to_wide_z(&path);

    unsafe {
        let mut session_ptr = WinHttpOpen(
            PCWSTR(ua_w.as_ptr()),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        );
        if session_ptr.is_null() {
            session_ptr = WinHttpOpen(
                PCWSTR(ua_w.as_ptr()),
                WINHTTP_ACCESS_TYPE_DEFAULT_PROXY,
                PCWSTR::null(),
                PCWSTR::null(),
                0,
            );
        }
        if session_ptr.is_null() {
            return Err(HttpError::Other("WinHttpOpen failed".to_string()));
        }
        let session = WinHttpHandle(session_ptr);
        let _ = WinHttpSetTimeouts(session.0, 10_000, 10_000, 15_000, 60_000);

        let connect_ptr = WinHttpConnect(session.0, PCWSTR(host_w.as_ptr()), port, 0);
        if connect_ptr.is_null() {
            return Err(HttpError::Other(format!("Failed to connect to {host}")));
        }
        let connect = WinHttpHandle(connect_ptr);

        let req_ptr = WinHttpOpenRequest(
            connect.0,
            w!("GET"),
            PCWSTR(path_w.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            std::ptr::null(),
            WINHTTP_FLAG_SECURE,
        );
        if req_ptr.is_null() {
            return Err(HttpError::Other("WinHttpOpenRequest failed".to_string()));
        }
        let req = WinHttpHandle(req_ptr);

        let redirect_policy: u32 = WINHTTP_OPTION_REDIRECT_POLICY_DISALLOW_HTTPS_TO_HTTP;
        let _ = WinHttpSetOption(
            Some(req.0 as *const c_void),
            WINHTTP_OPTION_REDIRECT_POLICY,
            Some(&redirect_policy.to_le_bytes()),
        );

        let headers_w: Vec<u16> = "Accept: application/vnd.github+json\r\n"
            .encode_utf16()
            .collect();
        WinHttpSendRequest(req.0, Some(&headers_w), None, 0, 0, 0)
            .map_err(|e| HttpError::Other(format!("Network request failed: {e}")))?;
        WinHttpReceiveResponse(req.0, std::ptr::null_mut())
            .map_err(|e| HttpError::Other(format!("Failed to receive HTTP response: {e}")))?;

        let mut status_code: u32 = 0;
        let mut status_len = std::mem::size_of::<u32>() as u32;
        WinHttpQueryHeaders(
            req.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some(&mut status_code as *mut u32 as *mut c_void),
            &mut status_len,
            std::ptr::null_mut(),
        )
        .map_err(|e| HttpError::Other(format!("Failed to read HTTP status: {e}")))?;

        match status_code {
            200 => {}
            403 => {
                return Err(HttpError::Other(
                    "GitHub API rate limit reached — try again later".to_string(),
                ))
            }
            404 => return Err(HttpError::NotFound),
            other => return Err(HttpError::Other(format!("HTTP status {other}"))),
        }

        let mut content_len: u32 = 0;
        let mut cl_size = std::mem::size_of::<u32>() as u32;
        let total_len = if WinHttpQueryHeaders(
            req.0,
            WINHTTP_QUERY_CONTENT_LENGTH | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some(&mut content_len as *mut u32 as *mut c_void),
            &mut cl_size,
            std::ptr::null_mut(),
        )
        .is_ok()
            && content_len > 0
        {
            if content_len as usize > max_bytes {
                return Err(HttpError::Other(
                    "Response exceeds maximum allowed size".to_string(),
                ));
            }
            Some(content_len as u64)
        } else {
            None
        };

        let mut out = Vec::with_capacity(total_len.unwrap_or(8192).min(max_bytes as u64) as usize);
        let mut buf = vec![0u8; 32 * 1024];
        loop {
            let mut avail: u32 = 0;
            WinHttpQueryDataAvailable(req.0, &mut avail)
                .map_err(|e| HttpError::Other(format!("Network read check failed: {e}")))?;
            if avail == 0 {
                break;
            }
            let mut remaining = avail as usize;
            while remaining > 0 {
                let to_read = remaining.min(buf.len()) as u32;
                let mut read_now: u32 = 0;
                WinHttpReadData(req.0, buf.as_mut_ptr() as *mut c_void, to_read, &mut read_now)
                    .map_err(|e| HttpError::Other(format!("Network read failed: {e}")))?;
                if read_now == 0 {
                    break;
                }
                let n = read_now as usize;
                if out.len() + n > max_bytes {
                    return Err(HttpError::Other(
                        "Response exceeds maximum allowed size".to_string(),
                    ));
                }
                out.extend_from_slice(&buf[..n]);
                remaining = remaining.saturating_sub(n);
                on_progress(out.len() as u64, total_len);
            }
        }
        on_progress(out.len() as u64, total_len);
        Ok(out)
    }
}

// ---------------------------------------------------------------------------
// Pure-Rust parsing & verification helpers
// ---------------------------------------------------------------------------

pub fn parse_semver(s: &str) -> Option<(u64, u64, u64)> {
    let trimmed = s.trim();
    let without_v = trimmed
        .strip_prefix('v')
        .or_else(|| trimmed.strip_prefix('V'))
        .unwrap_or(trimmed);
    let core = without_v.split(['-', '+']).next()?.trim();
    if core.is_empty() {
        return None;
    }
    let parts: Vec<&str> = core.split('.').collect();
    if parts.len() < 2 || parts.len() > 3 {
        return None;
    }
    let maj = parts[0].parse::<u64>().ok()?;
    let min = parts[1].parse::<u64>().ok()?;
    let pat = if parts.len() == 3 {
        parts[2].parse::<u64>().ok()?
    } else {
        0
    };
    Some((maj, min, pat))
}

pub fn is_newer_version(current: &str, candidate: &str) -> bool {
    match (parse_semver(current), parse_semver(candidate)) {
        (Some(cur), Some(cand)) => cand > cur,
        _ => false,
    }
}

pub fn parse_https_url(url: &str) -> Result<(String, u16, String), String> {
    let rest = url
        .strip_prefix("https://")
        .ok_or_else(|| "URL must use https://".to_string())?;
    let (authority, path) = match rest.find('/') {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, "/"),
    };
    if authority.is_empty() {
        return Err("URL missing host".to_string());
    }
    let (host, port) = if let Some((h, p_str)) = authority.rsplit_once(':') {
        if !h.is_empty() && !p_str.is_empty() && p_str.chars().all(|c| c.is_ascii_digit()) {
            let port = p_str
                .parse::<u16>()
                .map_err(|_| "Invalid port in URL".to_string())?;
            (h.to_string(), port)
        } else {
            (authority.to_string(), 443)
        }
    } else {
        (authority.to_string(), 443)
    };
    if host.is_empty() {
        return Err("URL missing host".to_string());
    }
    Ok((host, port, path.to_string()))
}

pub fn parse_sha256sums(text: &str, target_filename: &str) -> Option<String> {
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut parts = line.split_whitespace();
        let (Some(hash), Some(name)) = (parts.next(), parts.next()) else {
            continue;
        };
        if hash.len() != 64 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
            continue;
        }
        let clean_name = name.trim_start_matches('*');
        let base_name = clean_name.rsplit(['/', '\\']).next().unwrap_or(clean_name);
        if base_name.eq_ignore_ascii_case(target_filename) {
            return Some(hash.to_ascii_lowercase());
        }
    }
    None
}

#[derive(Deserialize)]
struct GitHubAsset {
    name: String,
    browser_download_url: String,
    #[serde(default)]
    size: Option<u64>,
}

#[derive(Deserialize)]
struct GitHubRelease {
    tag_name: String,
    html_url: String,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    assets: Vec<GitHubAsset>,
}

pub fn parse_github_release(json: &str) -> Result<ReleaseInfo, String> {
    let rel: GitHubRelease = serde_json::from_str(json)
        .map_err(|e| format!("Failed to parse GitHub release JSON: {e}"))?;
    if rel.draft || rel.prerelease {
        return Err("Latest release is a draft or prerelease".to_string());
    }
    let (maj, min, pat) = parse_semver(&rel.tag_name)
        .ok_or_else(|| format!("Invalid release tag version: {}", rel.tag_name))?;
    let version = format!("{maj}.{min}.{pat}");

    let _ = parse_https_url(&rel.html_url)?;

    let exe_asset = rel
        .assets
        .iter()
        .find(|a| a.name.eq_ignore_ascii_case("canopy.exe"))
        .ok_or_else(|| "Release does not contain canopy.exe asset".to_string())?;
    let _ = parse_https_url(&exe_asset.browser_download_url)?;

    let checksums_url = rel
        .assets
        .iter()
        .find(|a| a.name.eq_ignore_ascii_case("SHA256SUMS.txt"))
        .and_then(|a| {
            parse_https_url(&a.browser_download_url)
                .ok()
                .map(|_| a.browser_download_url.clone())
        });

    Ok(ReleaseInfo {
        version,
        tag: rel.tag_name,
        html_url: rel.html_url,
        exe_url: exe_asset.browser_download_url.clone(),
        exe_size: exe_asset.size,
        checksums_url,
        notes: rel.body.unwrap_or_default(),
    })
}

/// Pure-Rust FIPS 180-4 SHA-256 returning lowercase 64-char hex.
pub fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];

    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut padded = Vec::with_capacity(data.len() + 72);
    padded.extend_from_slice(data);
    padded.push(0x80);
    while padded.len() % 64 != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());

    for chunk in padded.chunks_exact(64) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            let o = i * 4;
            w[i] = u32::from_be_bytes([chunk[o], chunk[o + 1], chunk[o + 2], chunk[o + 3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }

        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }

        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }

    let mut hex = String::with_capacity(64);
    for word in h {
        use std::fmt::Write;
        let _ = write!(&mut hex, "{word:08x}");
    }
    hex
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semver_parsing_and_comparison() {
        assert_eq!(parse_semver("0.2.0"), Some((0, 2, 0)));
        assert_eq!(parse_semver("v1.4.9"), Some((1, 4, 9)));
        assert_eq!(parse_semver("V2.3"), Some((2, 3, 0)));
        assert_eq!(parse_semver("v1.2.3-beta.1+build7"), Some((1, 2, 3)));
        assert_eq!(parse_semver("invalid"), None);
        assert_eq!(parse_semver("1"), None);

        assert!(is_newer_version("0.2.0", "v0.2.1"));
        assert!(is_newer_version("0.2.0", "0.3.0"));
        assert!(is_newer_version("0.2.0", "1.0.0"));
        assert!(!is_newer_version("0.2.0", "v0.2.0"));
        assert!(!is_newer_version("0.2.0", "0.1.9"));
    }

    #[test]
    fn https_url_parsing_validates_and_splits() {
        assert_eq!(
            parse_https_url("https://api.github.com/repos/ChrisZo11/Canopy/releases/latest"),
            Ok((
                "api.github.com".to_string(),
                443,
                "/repos/ChrisZo11/Canopy/releases/latest".to_string()
            ))
        );
        assert_eq!(
            parse_https_url("https://example.com:8443/path?a=1"),
            Ok(("example.com".to_string(), 8443, "/path?a=1".to_string()))
        );
        assert!(parse_https_url("http://example.com/canopy.exe").is_err());
        assert!(parse_https_url("https:///nohost").is_err());
    }

    #[test]
    fn sha256_matches_nist_vectors() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            sha256_hex(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
    }

    #[test]
    fn parse_sha256sums_extracts_target_hash() {
        let sample = "\
0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef  Canopy-Setup.exe\n\
ABCDEF0123456789abcdef0123456789abcdef0123456789abcdef0123456789 *canopy.exe\n";
        assert_eq!(
            parse_sha256sums(sample, "canopy.exe"),
            Some("abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789".to_string())
        );
        assert_eq!(parse_sha256sums(sample, "missing.exe"), None);
    }

    #[test]
    fn parse_sha256sums_skips_malformed_lines() {
        let sample = "\
# comment\n\
only_one_token\n\
not-a-hex-hash  canopy.exe\n\
ABCDEF0123456789abcdef0123456789abcdef0123456789abcdef0123456789 *canopy.exe\n";
        assert_eq!(
            parse_sha256sums(sample, "canopy.exe"),
            Some("abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789".to_string())
        );
        assert_eq!(parse_sha256sums("only_one_token\n", "canopy.exe"), None);
    }

    #[test]
    fn parse_github_release_extracts_assets() {
        let json = r#"{
            "tag_name": "v0.3.0",
            "html_url": "https://github.com/ChrisZo11/Canopy/releases/tag/v0.3.0",
            "body": "Bug fixes and polish",
            "draft": false,
            "prerelease": false,
            "assets": [
                {
                    "name": "Canopy-Setup.exe",
                    "browser_download_url": "https://github.com/ChrisZo11/Canopy/releases/download/v0.3.0/Canopy-Setup.exe",
                    "size": 2400000
                },
                {
                    "name": "canopy.exe",
                    "browser_download_url": "https://github.com/ChrisZo11/Canopy/releases/download/v0.3.0/canopy.exe",
                    "size": 1800000
                },
                {
                    "name": "SHA256SUMS.txt",
                    "browser_download_url": "https://github.com/ChrisZo11/Canopy/releases/download/v0.3.0/SHA256SUMS.txt",
                    "size": 180
                }
            ]
        }"#;
        let rel = parse_github_release(json).expect("valid release JSON");
        assert_eq!(rel.version, "0.3.0");
        assert_eq!(rel.tag, "v0.3.0");
        assert_eq!(rel.exe_size, Some(1_800_000));
        assert!(rel.checksums_url.is_some());

        let draft = r#"{"tag_name":"v0.3.1","html_url":"https://github.com/ChrisZo11/Canopy/releases","draft":true,"assets":[]}"#;
        assert!(parse_github_release(draft).is_err());
    }

    #[test]
    fn check_dialog_content_maps_terminal_statuses() {
        assert_eq!(
            check_dialog_content(&UpdateStatus::UpToDate),
            Some(CheckDialogContent {
                heading: "No Updates".to_string(),
                body: "You are running the latest version".to_string(),
                kind: DialogKind::Info,
            })
        );
        let rel = ReleaseInfo {
            version: "0.4.0".to_string(),
            tag: "v0.4.0".to_string(),
            html_url: "https://github.com/ChrisZo11/Canopy/releases/tag/v0.4.0".to_string(),
            exe_url: "https://github.com/ChrisZo11/Canopy/releases/download/v0.4.0/canopy.exe"
                .to_string(),
            exe_size: None,
            checksums_url: None,
            notes: String::new(),
        };
        assert_eq!(
            check_dialog_content(&UpdateStatus::Available(rel)),
            Some(CheckDialogContent {
                heading: "Canopy v0.4.0 is available".to_string(),
                body: "Would you like to download and install this update now?".to_string(),
                kind: DialogKind::AskUpdate,
            })
        );
        assert_eq!(
            check_dialog_content(&UpdateStatus::Error("Offline".to_string())),
            Some(CheckDialogContent {
                heading: "Update Check Failed".to_string(),
                body: "Offline".to_string(),
                kind: DialogKind::Error,
            })
        );
        assert_eq!(check_dialog_content(&UpdateStatus::Checking), None);
        assert_eq!(check_dialog_content(&UpdateStatus::Idle), None);
    }
}
