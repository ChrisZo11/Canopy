use std::mem::size_of;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::Mutex;

use windows::core::{w, Interface, HRESULT};
use windows::Win32::Foundation::{
    BOOL, CloseHandle, FILETIME, HWND, LPARAM, RPC_E_CHANGED_MODE, S_FALSE, S_OK,
};
use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
use windows::Win32::Media::Audio::{
    eCapture, eCommunications, eConsole, eRender, AudioSessionStateActive,
    AudioSessionStateInactive, ERole, IAudioSessionControl2, IAudioSessionManager2,
    IMMDeviceEnumerator, MMDeviceEnumerator,
};
use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_ALL,
    COINIT_MULTITHREADED,
};
use windows::Win32::System::SystemInformation::{
    GetTickCount64, GlobalMemoryStatusEx, MEMORYSTATUSEX,
};
use windows::Win32::System::Threading::{
    GetSystemTimes, OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::Shell::{
    FileOpenDialog, IFileOpenDialog, FOS_PATHMUSTEXIST, FOS_PICKFOLDERS, SIGDN_FILESYSPATH,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetWindowTextW, GetWindowThreadProcessId, IsWindowVisible, SystemParametersInfoW,
    SPIF_SENDCHANGE, SPIF_UPDATEINIFILE, SPI_GETDESKWALLPAPER, SPI_SETDESKWALLPAPER,
    SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
};

const MIC_FLAG_AVAILABLE: u8 = 0x01;
const MIC_FLAG_MUTED: u8 = 0x02;
const BYTES_PER_GIB: f64 = 1024.0 * 1024.0 * 1024.0;

static MIC_STATE: AtomicU8 = AtomicU8::new(0);
static VITALS: Mutex<VitalsState> = Mutex::new(VitalsState {
    prev_cpu: None,
    cached: VitalsSnapshot {
        cpu_pct: 0.0,
        ram_pct: 0.0,
        ram_used_gb: 0.0,
        ram_total_gb: 0.0,
        disk_pct: 0.0,
        disk_used_gb: 0.0,
        disk_total_gb: 0.0,
        disk_valid: false,
        uptime_secs: 0,
        valid: false,
    },
});

// --- Global Mic Mute (Win32 Core Audio) ---

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct MicState {
    pub available: bool,
    pub muted: bool,
}

fn pack_mic_state(state: MicState) -> u8 {
    let mut bits = 0u8;
    if state.available {
        bits |= MIC_FLAG_AVAILABLE;
    }
    if state.available && state.muted {
        bits |= MIC_FLAG_MUTED;
    }
    bits
}

fn unpack_mic_state(bits: u8) -> MicState {
    let available = (bits & MIC_FLAG_AVAILABLE) != 0;
    MicState {
        available,
        muted: available && (bits & MIC_FLAG_MUTED) != 0,
    }
}

fn store_mic_state(state: MicState) -> MicState {
    let normalized = MicState {
        available: state.available,
        muted: state.available && state.muted,
    };
    MIC_STATE.store(pack_mic_state(normalized), Ordering::Release);
    normalized
}

struct ComGuard {
    should_uninit: bool,
    ok: bool,
}

impl ComGuard {
    fn init() -> Self {
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        let (ok, should_uninit) = com_init_outcome(hr);
        Self { should_uninit, ok }
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.should_uninit {
            unsafe {
                CoUninitialize();
            }
        }
    }
}

fn com_init_outcome(hr: HRESULT) -> (bool, bool) {
    if hr == S_OK || hr == S_FALSE {
        (true, true)
    } else if hr == RPC_E_CHANGED_MODE {
        (true, false)
    } else {
        (false, false)
    }
}

fn default_mic_volume() -> Option<IAudioEndpointVolume> {
    unsafe {
        let enumerator: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()?;
        let device = enumerator
            .GetDefaultAudioEndpoint(eCapture, eCommunications)
            .or_else(|_| enumerator.GetDefaultAudioEndpoint(eCapture, eConsole))
            .ok()?;
        device.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None).ok()
    }
}

pub fn cached_mic_state() -> MicState {
    unpack_mic_state(MIC_STATE.load(Ordering::Acquire))
}

pub fn read_mic_state() -> MicState {
    let com = ComGuard::init();
    if !com.ok {
        return store_mic_state(MicState::default());
    }
    let state = default_mic_volume()
        .and_then(|vol| unsafe { vol.GetMute().ok() })
        .map(|muted| MicState {
            available: true,
            muted: muted.as_bool(),
        })
        .unwrap_or_default();
    store_mic_state(state)
}

pub fn toggle_mic_mute() -> MicState {
    let com = ComGuard::init();
    if !com.ok {
        return store_mic_state(MicState::default());
    }
    let Some(vol) = default_mic_volume() else {
        return store_mic_state(MicState::default());
    };
    let current = match unsafe { vol.GetMute() } {
        Ok(b) => b.as_bool(),
        Err(_) => return store_mic_state(MicState::default()),
    };
    let target = !current;
    let applied = unsafe { vol.SetMute(target, std::ptr::null()) }.is_ok();
    store_mic_state(MicState {
        available: true,
        muted: if applied { target } else { current },
    })
}

// --- Live Vitals (CPU % & RAM, strictly on-demand) ---

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct VitalsSnapshot {
    pub cpu_pct: f32,
    pub ram_pct: f32,
    pub ram_used_gb: f32,
    pub ram_total_gb: f32,
    pub disk_pct: f32,
    pub disk_used_gb: f32,
    pub disk_total_gb: f32,
    pub disk_valid: bool,
    pub uptime_secs: u64,
    pub valid: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct CpuSample {
    idle: u64,
    kernel: u64,
    user: u64,
}

struct VitalsState {
    prev_cpu: Option<CpuSample>,
    cached: VitalsSnapshot,
}

fn filetime_to_u64(ft: FILETIME) -> u64 {
    ((ft.dwHighDateTime as u64) << 32) | (ft.dwLowDateTime as u64)
}

/// Computes CPU utilization percentage from two `GetSystemTimes` samples.
/// On Win32, `kernel` includes `idle`.
fn compute_cpu_pct(prev: CpuSample, curr: CpuSample) -> Option<f32> {
    let d_idle = curr.idle.saturating_sub(prev.idle);
    let d_kernel = curr.kernel.saturating_sub(prev.kernel);
    let d_user = curr.user.saturating_sub(prev.user);
    let total = d_kernel.saturating_add(d_user);
    if total == 0 {
        return None;
    }
    let busy = d_kernel.saturating_sub(d_idle).saturating_add(d_user);
    Some(((busy as f64 / total as f64) * 100.0).clamp(0.0, 100.0) as f32)
}

fn compute_ram(total_phys: u64, avail_phys: u64, memory_load: u32) -> (f32, f32, f32) {
    let used_phys = total_phys.saturating_sub(avail_phys);
    let ram_total_gb = (total_phys as f64 / BYTES_PER_GIB) as f32;
    let ram_used_gb = (used_phys as f64 / BYTES_PER_GIB) as f32;
    let ram_pct = if total_phys > 0 {
        ((used_phys as f64 / total_phys as f64) * 100.0).clamp(0.0, 100.0) as f32
    } else {
        (memory_load as f32).clamp(0.0, 100.0)
    };
    (ram_pct, ram_used_gb, ram_total_gb)
}

fn compute_disk(total_bytes: u64, free_bytes: u64) -> (f32, f32, f32) {
    let used_bytes = total_bytes.saturating_sub(free_bytes);
    let total_gb = (total_bytes as f64 / BYTES_PER_GIB) as f32;
    let used_gb = (used_bytes as f64 / BYTES_PER_GIB) as f32;
    let pct = if total_bytes > 0 {
        ((used_bytes as f64 / total_bytes as f64) * 100.0).clamp(0.0, 100.0) as f32
    } else {
        0.0
    };
    (pct, used_gb, total_gb)
}

fn read_disk_sample() -> Option<(f32, f32, f32)> {
    // shortcut: reads C:\ only; upgrade to %SystemDrive% if non-C Windows installs need it
    let mut total: u64 = 0;
    let mut free: u64 = 0;
    unsafe { GetDiskFreeSpaceExW(w!("C:\\"), None, Some(&mut total), Some(&mut free)) }.ok()?;
    Some(compute_disk(total, free))
}

fn read_cpu_sample() -> Option<CpuSample> {
    let mut idle = FILETIME::default();
    let mut kernel = FILETIME::default();
    let mut user = FILETIME::default();
    unsafe { GetSystemTimes(Some(&mut idle), Some(&mut kernel), Some(&mut user)) }.ok()?;
    Some(CpuSample {
        idle: filetime_to_u64(idle),
        kernel: filetime_to_u64(kernel),
        user: filetime_to_u64(user),
    })
}

fn read_ram_sample() -> Option<(f32, f32, f32)> {
    let mut mem = MEMORYSTATUSEX {
        dwLength: size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    unsafe { GlobalMemoryStatusEx(&mut mem) }.ok()?;
    Some(compute_ram(mem.ullTotalPhys, mem.ullAvailPhys, mem.dwMemoryLoad))
}

pub fn sample_vitals() -> VitalsSnapshot {
    let cpu_sample = read_cpu_sample();
    let ram_sample = read_ram_sample();
    let disk_sample = read_disk_sample();
    let uptime_secs = unsafe { GetTickCount64() } / 1000;

    let mut state = VITALS.lock().unwrap_or_else(|e| e.into_inner());
    let mut snap = state.cached;

    if let Some(curr) = cpu_sample {
        if let Some(prev) = state.prev_cpu {
            if let Some(pct) = compute_cpu_pct(prev, curr) {
                snap.cpu_pct = pct;
                state.prev_cpu = Some(curr);
            }
        } else {
            // Store baseline on first sample; leave cpu_pct at previous cached (0.0).
            state.prev_cpu = Some(curr);
        }
    }

    if let Some((ram_pct, ram_used_gb, ram_total_gb)) = ram_sample {
        snap.ram_pct = ram_pct;
        snap.ram_used_gb = ram_used_gb;
        snap.ram_total_gb = ram_total_gb;
    }

    if let Some((disk_pct, disk_used_gb, disk_total_gb)) = disk_sample {
        snap.disk_pct = disk_pct;
        snap.disk_used_gb = disk_used_gb;
        snap.disk_total_gb = disk_total_gb;
        snap.disk_valid = disk_total_gb > 0.0;
    }

    snap.uptime_secs = uptime_secs;
    snap.valid = cpu_sample.is_some() || ram_sample.is_some() || snap.valid;
    state.cached = snap;
    snap
}

// --- Wallpaper Folder Cycler ---

pub fn pick_wallpaper_folder(owner: HWND) -> Option<String> {
    let _com = ComGuard::init();
    unsafe {
        let dialog: IFileOpenDialog =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_ALL).ok()?;
        let opts = dialog.GetOptions().ok()?;
        let _ = dialog.SetOptions(opts | FOS_PICKFOLDERS | FOS_PATHMUSTEXIST);
        let _ = dialog.SetTitle(w!("Choose Wallpaper Folder"));
        if dialog.Show(owner).is_err() {
            return None;
        }
        let item = dialog.GetResult().ok()?;
        let pwstr = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let s = pwstr.to_string().ok();
        CoTaskMemFree(Some(pwstr.0 as *const core::ffi::c_void));
        s.map(|v| v.trim().to_string()).filter(|v| !v.is_empty())
    }
}

fn next_wallpaper_in_list(files: &[String], current: Option<&str>) -> Option<String> {
    if files.is_empty() {
        return None;
    }
    if let Some(cur) = current {
        if let Some(idx) = files.iter().position(|f| f.eq_ignore_ascii_case(cur)) {
            return Some(files[(idx + 1) % files.len()].clone());
        }
    }
    Some(files[0].clone())
}

fn list_wallpapers_in_dir(dir: &str) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let is_img = path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| {
                matches!(
                    e.to_ascii_lowercase().as_str(),
                    "jpg" | "jpeg" | "png" | "bmp" | "webp"
                )
            })
            .unwrap_or(false);
        if is_img {
            files.push(path.to_string_lossy().into_owned());
        }
    }
    files.sort_by(|a, b| a.to_ascii_lowercase().cmp(&b.to_ascii_lowercase()));
    files
}

fn current_wallpaper_path() -> Option<String> {
    let mut buf = [0u16; 520];
    let ok = unsafe {
        SystemParametersInfoW(
            SPI_GETDESKWALLPAPER,
            buf.len() as u32,
            Some(buf.as_mut_ptr() as *mut core::ffi::c_void),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
        .is_ok()
    };
    if !ok {
        return None;
    }
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    let path = String::from_utf16_lossy(&buf[..end]).trim().to_string();
    if path.is_empty() { None } else { Some(path) }
}

pub fn cycle_wallpaper_in_dir(dir: &str) -> Option<String> {
    let files = list_wallpapers_in_dir(dir);
    let next = next_wallpaper_in_list(&files, current_wallpaper_path().as_deref())?;
    let mut wide: Vec<u16> = next.encode_utf16().chain(std::iter::once(0)).collect();
    let ok = unsafe {
        SystemParametersInfoW(
            SPI_SETDESKWALLPAPER,
            0,
            Some(wide.as_mut_ptr() as *mut core::ffi::c_void),
            SPIF_UPDATEINIFILE | SPIF_SENDCHANGE,
        )
        .is_ok()
    };
    if ok { Some(next) } else { None }
}

// --- Active Call Detection (Core Audio capture sessions) ---

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveCall {
    pub app_name: &'static str,
    pub exe_path: String,
    pub started_ms: u64,
}

pub fn classify_call_app(exe_path: &str) -> Option<&'static str> {
    let name = exe_path.rsplit(['\\', '/']).next()?.to_ascii_lowercase();
    match name.as_str() {
        "discord.exe" | "discordptb.exe" | "discordcanary.exe" | "vesktop.exe" => Some("Discord"),
        "whatsapp.exe" | "whatsapp.root.exe" => Some("WhatsApp"),
        "ms-teams.exe" | "teams.exe" => Some("Teams"),
        "zoom.exe" => Some("Zoom"),
        "telegram.exe" => Some("Telegram"),
        _ => None,
    }
}

fn process_image_path(pid: u32) -> Option<String> {
    if pid == 0 {
        return None;
    }
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 520];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_WIN32,
            windows::core::PWSTR(buf.as_mut_ptr()),
            &mut len,
        )
        .is_ok();
        let _ = CloseHandle(handle);
        if ok && len > 0 {
            Some(String::from_utf16_lossy(&buf[..len as usize]))
        } else {
            None
        }
    }
}

fn find_active_capture_call_on_role(
    enumerator: &IMMDeviceEnumerator,
    role: ERole,
) -> Option<(&'static str, String)> {
    unsafe {
        let device = enumerator.GetDefaultAudioEndpoint(eCapture, role).ok()?;
        let mgr = device.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None).ok()?;
        let sessions = mgr.GetSessionEnumerator().ok()?;
        let count = sessions.GetCount().ok()?;
        for i in 0..count {
            let Ok(ctrl) = sessions.GetSession(i) else {
                continue;
            };
            if ctrl.GetState().ok() != Some(AudioSessionStateActive) {
                continue;
            }
            let Ok(ctrl2) = ctrl.cast::<IAudioSessionControl2>() else {
                continue;
            };
            let Ok(pid) = ctrl2.GetProcessId() else {
                continue;
            };
            let Some(path) = process_image_path(pid) else {
                continue;
            };
            if let Some(app_name) = classify_call_app(&path) {
                return Some((app_name, path));
            }
        }
        None
    }
}

pub fn detect_active_call() -> Option<(&'static str, String)> {
    let com = ComGuard::init();
    if !com.ok {
        return None;
    }
    let enumerator: IMMDeviceEnumerator =
        unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()? };
    find_active_capture_call_on_role(&enumerator, eCommunications)
        .or_else(|| find_active_capture_call_on_role(&enumerator, eConsole))
}

// --- Desktop Video Player Fallback (VLC, mpv, MPC, PotPlayer, WMP) ---

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesktopMediaInfo {
    pub source: &'static str,
    pub title: String,
    pub exe_path: String,
    pub playing: bool,
}

pub fn classify_desktop_player(exe_path: &str) -> Option<&'static str> {
    let name = exe_path.rsplit(['\\', '/']).next()?.to_ascii_lowercase();
    match name.as_str() {
        "vlc.exe" => Some("VLC"),
        "mpv.exe" => Some("mpv"),
        "mpc-hc.exe" | "mpc-hc64.exe" => Some("MPC-HC"),
        "mpc-be.exe" | "mpc-be64.exe" => Some("MPC-BE"),
        "potplayermini.exe" | "potplayermini64.exe" => Some("PotPlayer"),
        "wmplayer.exe" => Some("Windows Media Player"),
        _ => None,
    }
}

pub fn clean_player_window_title(raw: &str, player: &str) -> Option<String> {
    let mut t = raw.trim();
    if t.is_empty() {
        return None;
    }
    let suffixes = [
        " - VLC media player",
        " - mpv",
        " - Media Player Classic",
        " - MPC-HC",
        " - MPC-BE",
        " - PotPlayer",
        " - Windows Media Player",
    ];
    for suf in suffixes {
        if t.len() >= suf.len() && t[t.len() - suf.len()..].eq_ignore_ascii_case(suf) {
            t = t[..t.len() - suf.len()].trim();
            break;
        }
    }
    let dyn_suf = format!(" - {player}");
    if t.len() >= dyn_suf.len() && t[t.len() - dyn_suf.len()..].eq_ignore_ascii_case(&dyn_suf) {
        t = t[..t.len() - dyn_suf.len()].trim();
    }
    let low = t.to_ascii_lowercase();
    if t.is_empty()
        || low == player.to_ascii_lowercase()
        || matches!(
            low.as_str(),
            "vlc media player"
                | "mpv"
                | "mpc-hc"
                | "mpc-be"
                | "potplayer"
                | "windows media player"
        )
    {
        return None;
    }
    Some(t.to_string())
}

struct FindPidTitleCtx {
    target_pid: u32,
    title: Option<String>,
}

unsafe extern "system" fn enum_pid_window_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let ctx = &mut *(lparam.0 as *mut FindPidTitleCtx);
    if !IsWindowVisible(hwnd).as_bool() {
        return BOOL(1);
    }
    let mut pid: u32 = 0;
    GetWindowThreadProcessId(hwnd, Some(&mut pid));
    if pid != ctx.target_pid {
        return BOOL(1);
    }
    let mut buf = [0u16; 512];
    let len = GetWindowTextW(hwnd, &mut buf);
    if len > 0 {
        let s = String::from_utf16_lossy(&buf[..len as usize]);
        let trimmed = s.trim();
        if !trimmed.is_empty() {
            ctx.title = Some(trimmed.to_string());
            return BOOL(0);
        }
    }
    BOOL(1)
}

fn find_window_title_for_pid(target_pid: u32) -> Option<String> {
    let mut ctx = FindPidTitleCtx {
        target_pid,
        title: None,
    };
    unsafe {
        let _ = EnumWindows(
            Some(enum_pid_window_proc),
            LPARAM(&mut ctx as *mut FindPidTitleCtx as isize),
        );
    }
    ctx.title
}

pub fn detect_desktop_player_media() -> Option<DesktopMediaInfo> {
    let com = ComGuard::init();
    if !com.ok {
        return None;
    }
    unsafe {
        let enumerator: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()?;
        let device = enumerator.GetDefaultAudioEndpoint(eRender, eConsole).ok()?;
        let mgr = device.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None).ok()?;
        let sessions = mgr.GetSessionEnumerator().ok()?;
        let count = sessions.GetCount().ok()?;
        let mut paused_fallback: Option<DesktopMediaInfo> = None;

        for i in 0..count {
            let Ok(ctrl) = sessions.GetSession(i) else {
                continue;
            };
            let state = ctrl.GetState().ok();
            let playing = if state == Some(AudioSessionStateActive) {
                true
            } else if state == Some(AudioSessionStateInactive) {
                false
            } else {
                continue;
            };
            let Ok(ctrl2) = ctrl.cast::<IAudioSessionControl2>() else {
                continue;
            };
            let Ok(pid) = ctrl2.GetProcessId() else {
                continue;
            };
            let Some(path) = process_image_path(pid) else {
                continue;
            };
            let Some(source) = classify_desktop_player(&path) else {
                continue;
            };
            let Some(raw_title) = find_window_title_for_pid(pid) else {
                continue;
            };
            let Some(title) = clean_player_window_title(&raw_title, source) else {
                continue;
            };
            let info = DesktopMediaInfo {
                source,
                title,
                exe_path: path,
                playing,
            };
            if playing {
                return Some(info);
            }
            if paused_fallback.is_none() {
                paused_fallback = Some(info);
            }
        }
        paused_fallback
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Foundation::E_FAIL;

    #[test]
    fn cpu_delta_calculation_and_edge_cases() {
        // kernel includes idle: d_idle=75, d_kernel=100 (so 25 kernel busy), d_user=50
        // busy = (100 - 75) + 50 = 75, total = 100 + 50 = 150 => 50%
        let prev = CpuSample {
            idle: 1000,
            kernel: 2000,
            user: 500,
        };
        let curr = CpuSample {
            idle: 1075,
            kernel: 2100,
            user: 550,
        };
        let pct = compute_cpu_pct(prev, curr).unwrap();
        assert!((pct - 50.0).abs() < 1e-4, "expected 50.0, got {pct}");

        // Zero delta returns None so callers don't overwrite with bogus 0%.
        assert_eq!(compute_cpu_pct(prev, prev), None);

        // 100% busy (no idle advance).
        let full = CpuSample {
            idle: 1000,
            kernel: 2100,
            user: 600,
        };
        let pct_full = compute_cpu_pct(prev, full).unwrap();
        assert!((pct_full - 100.0).abs() < 1e-4, "expected 100.0, got {pct_full}");

        // 0% busy (all kernel time is idle, no user time).
        let idle_only = CpuSample {
            idle: 1200,
            kernel: 2200,
            user: 500,
        };
        let pct_idle = compute_cpu_pct(prev, idle_only).unwrap();
        assert!((pct_idle - 0.0).abs() < 1e-4, "expected 0.0, got {pct_idle}");

        // If idle delta exceeds kernel delta, saturating_sub prevents underflow.
        let skewed = CpuSample {
            idle: 1200,
            kernel: 2050,
            user: 550,
        };
        let pct_skewed = compute_cpu_pct(prev, skewed).unwrap();
        assert!((pct_skewed - 50.0).abs() < 1e-4, "expected 50.0, got {pct_skewed}");
    }

    #[test]
    fn ram_gb_and_percent_math() {
        let gib = 1024u64 * 1024 * 1024;
        let (pct, used, total) = compute_ram(32 * gib, 8 * gib, 75);
        assert!((total - 32.0).abs() < 1e-4);
        assert!((used - 24.0).abs() < 1e-4);
        assert!((pct - 75.0).abs() < 1e-4);

        // Zero total falls back to clamped dwMemoryLoad.
        let (pct0, used0, total0) = compute_ram(0, 0, 140);
        assert_eq!(total0, 0.0);
        assert_eq!(used0, 0.0);
        assert_eq!(pct0, 100.0);

        // avail > total saturates used to 0.
        let (pct_sat, used_sat, total_sat) = compute_ram(16 * gib, 20 * gib, 0);
        assert_eq!(total_sat, 16.0);
        assert_eq!(used_sat, 0.0);
        assert_eq!(pct_sat, 0.0);
    }

    #[test]
    fn mic_state_pack_and_com_init_outcomes() {
        for avail in [false, true] {
            for muted in [false, true] {
                let raw = MicState {
                    available: avail,
                    muted,
                };
                let roundtrip = unpack_mic_state(pack_mic_state(raw));
                assert_eq!(roundtrip.available, avail);
                assert_eq!(roundtrip.muted, avail && muted);
            }
        }

        let _ = store_mic_state(MicState {
            available: true,
            muted: true,
        });
        assert_eq!(
            cached_mic_state(),
            MicState {
                available: true,
                muted: true,
            }
        );
        let _ = store_mic_state(MicState::default());
        assert_eq!(cached_mic_state(), MicState::default());

        assert_eq!(com_init_outcome(S_OK), (true, true));
        assert_eq!(com_init_outcome(S_FALSE), (true, true));
        assert_eq!(com_init_outcome(RPC_E_CHANGED_MODE), (true, false));
        assert_eq!(com_init_outcome(E_FAIL), (false, false));
    }

    #[test]
    fn classify_desktop_player_and_clean_title() {
        assert_eq!(classify_desktop_player(r"C:\Program Files\VideoLAN\VLC\vlc.exe"), Some("VLC"));
        assert_eq!(classify_desktop_player(r"C:\mpv\mpv.exe"), Some("mpv"));
        assert_eq!(classify_desktop_player(r"C:\MPC\mpc-hc64.exe"), Some("MPC-HC"));
        assert_eq!(classify_desktop_player(r"C:\MPC\mpc-be.exe"), Some("MPC-BE"));
        assert_eq!(classify_desktop_player(r"C:\Pot\PotPlayerMini64.exe"), Some("PotPlayer"));
        assert_eq!(classify_desktop_player(r"C:\WMP\wmplayer.exe"), Some("Windows Media Player"));
        assert_eq!(classify_desktop_player(r"C:\Apps\Spotify.exe"), None);

        assert_eq!(
            clean_player_window_title("Episode_01.mkv - VLC media player", "VLC"),
            Some("Episode_01.mkv".to_string())
        );
        assert_eq!(clean_player_window_title("VLC media player", "VLC"), None);
        assert_eq!(clean_player_window_title("movie.mp4 - mpv", "mpv"), Some("movie.mp4".to_string()));
        assert_eq!(clean_player_window_title("mpv", "mpv"), None);
        assert_eq!(clean_player_window_title("   ", "VLC"), None);
    }

    #[test]
    fn disk_gb_and_percent_math() {
        let gib = 1024u64 * 1024 * 1024;
        let (pct, used, total) = compute_disk(500 * gib, 125 * gib);
        assert!((total - 500.0).abs() < 1e-3);
        assert!((used - 375.0).abs() < 1e-3);
        assert!((pct - 75.0).abs() < 1e-3);

        let (pct0, used0, total0) = compute_disk(0, 0);
        assert_eq!((pct0, used0, total0), (0.0, 0.0, 0.0));

        let (pct_sat, used_sat, total_sat) = compute_disk(100 * gib, 120 * gib);
        assert_eq!(total_sat, 100.0);
        assert_eq!(used_sat, 0.0);
        assert_eq!(pct_sat, 0.0);
    }

    #[test]
    fn classify_call_app_matches_known_apps() {
        assert_eq!(classify_call_app(r"C:\Users\me\AppData\Local\Discord\app-1.0\Discord.exe"), Some("Discord"));
        assert_eq!(classify_call_app(r"C:\Apps\discordptb.exe"), Some("Discord"));
        assert_eq!(classify_call_app(r"C:\Apps\VESKTOP.EXE"), Some("Discord"));
        assert_eq!(classify_call_app(r"C:\Program Files\WindowsApps\WhatsApp.exe"), Some("WhatsApp"));
        assert_eq!(classify_call_app(r"C:\Apps\WhatsApp.Root.exe"), Some("WhatsApp"));
        assert_eq!(classify_call_app(r"C:\Apps\ms-teams.exe"), Some("Teams"));
        assert_eq!(classify_call_app(r"C:\Apps\Zoom.exe"), Some("Zoom"));
        assert_eq!(classify_call_app(r"C:\Apps\Telegram.exe"), Some("Telegram"));
        assert_eq!(classify_call_app(r"C:\Program Files\Google\Chrome\chrome.exe"), None);
        assert_eq!(classify_call_app(r"C:\Program Files\obs-studio\obs64.exe"), None);
        assert_eq!(classify_call_app(""), None);
    }

    #[test]
    fn next_wallpaper_in_list_cycles_and_wraps() {
        assert_eq!(next_wallpaper_in_list(&[], None), None);
        let list = vec![
            r"C:\Walls\a.png".to_string(),
            r"C:\Walls\b.jpg".to_string(),
            r"C:\Walls\c.webp".to_string(),
        ];
        assert_eq!(next_wallpaper_in_list(&list, None), Some(list[0].clone()));
        assert_eq!(next_wallpaper_in_list(&list, Some(r"C:\Other\x.png")), Some(list[0].clone()));
        assert_eq!(next_wallpaper_in_list(&list, Some(r"c:\walls\a.png")), Some(list[1].clone()));
        assert_eq!(next_wallpaper_in_list(&list, Some(r"C:\Walls\b.jpg")), Some(list[2].clone()));
        assert_eq!(next_wallpaper_in_list(&list, Some(r"C:\Walls\c.webp")), Some(list[0].clone()));
    }

    #[test]
    fn filetime_conversion() {
        let ft = FILETIME {
            dwLowDateTime: 0x1234_5678,
            dwHighDateTime: 0x0000_0002,
        };
        assert_eq!(filetime_to_u64(ft), 0x0000_0002_1234_5678);
    }
}
