use std::ffi::c_void;
use std::mem::size_of;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::Mutex;

use windows::core::{Interface, HRESULT, PCWSTR};
use windows::Win32::Foundation::{
    BOOL, CloseHandle, FILETIME, GlobalFree, HANDLE, HGLOBAL, HWND, LPARAM, POINT,
    RPC_E_CHANGED_MODE, S_FALSE, S_OK, WPARAM,
};
use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
use windows::Win32::Media::Audio::{
    eCapture, eCommunications, eConsole, eRender, AudioSessionStateActive,
    AudioSessionStateInactive, ERole, IAudioSessionControl2, IAudioSessionManager2,
    IMMDeviceEnumerator, MMDeviceEnumerator,
};
use windows::Win32::NetworkManagement::IpHelper::{
    FreeMibTable, GetIfTable2, IF_TYPE_SOFTWARE_LOOPBACK, IF_TYPE_TUNNEL, MIB_IF_TABLE2,
};
use windows::Win32::NetworkManagement::Ndis::IfOperStatusUp;
use windows::Win32::Storage::FileSystem::{
    GetDiskFreeSpaceExW, GetDriveTypeW, GetLogicalDriveStringsW,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_ALL, COINIT_MULTITHREADED,
};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
};
use windows::Win32::System::Diagnostics::Debug::MessageBeep;
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use windows::Win32::System::Ole::CF_HDROP;
use windows::Win32::System::SystemInformation::{
    GetTickCount64, GlobalMemoryStatusEx, MEMORYSTATUSEX,
};
use windows::Win32::System::Threading::{
    GetSystemTimes, OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::Shell::{DragAcceptFiles, DragFinish, DragQueryFileW, DROPFILES, HDROP};
use windows::Win32::UI::WindowsAndMessaging::{
    ChangeWindowMessageFilterEx, EnumWindows, GetWindowTextW, GetWindowThreadProcessId,
    IsWindowVisible, MB_ICONASTERISK, MSGFLT_ALLOW, WM_DROPFILES,
};

const MIC_FLAG_AVAILABLE: u8 = 0x01;
const MIC_FLAG_MUTED: u8 = 0x02;
const BYTES_PER_GIB: f64 = 1024.0 * 1024.0 * 1024.0;
pub const MAX_DISK_DRIVES: usize = 8;
const DRIVE_FIXED_TYPE: u32 = 3;
const NET_MAX_DELTA_MS: u64 = 5_000;

static MIC_STATE: AtomicU8 = AtomicU8::new(0);
static VITALS: Mutex<VitalsState> = Mutex::new(VitalsState {
    prev_cpu: None,
    prev_net: None,
    disk_tick: 0,
    cached: VitalsSnapshot {
        cpu_pct: 0.0,
        ram_pct: 0.0,
        ram_used_gb: 0.0,
        ram_total_gb: 0.0,
        disk_pct: 0.0,
        disk_used_gb: 0.0,
        disk_total_gb: 0.0,
        disk_valid: false,
        disks: [DiskDriveInfo {
            letter: 'C',
            used_gb: 0.0,
            total_gb: 0.0,
            pct: 0.0,
        }; MAX_DISK_DRIVES],
        disk_count: 0,
        net_down_bps: 0.0,
        net_up_bps: 0.0,
        net_valid: false,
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
pub struct DiskDriveInfo {
    pub letter: char,
    pub used_gb: f32,
    pub total_gb: f32,
    pub pct: f32,
}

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
    pub disks: [DiskDriveInfo; MAX_DISK_DRIVES],
    pub disk_count: u8,
    pub net_down_bps: f32,
    pub net_up_bps: f32,
    pub net_valid: bool,
    pub uptime_secs: u64,
    pub valid: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct CpuSample {
    idle: u64,
    kernel: u64,
    user: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct NetSample {
    in_octets: u64,
    out_octets: u64,
    tick_ms: u64,
}

struct VitalsState {
    prev_cpu: Option<CpuSample>,
    prev_net: Option<NetSample>,
    disk_tick: u32,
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

fn enumerate_fixed_drives() -> Vec<char> {
    let mut buf = [0u16; 256];
    let len = unsafe { GetLogicalDriveStringsW(Some(&mut buf)) } as usize;
    let mut drives: Vec<char> = Vec::new();
    if len > 0 {
        let slice = &buf[..len.min(buf.len())];
        let mut start = 0usize;
        while start < slice.len() {
            let mut end = start;
            while end < slice.len() && slice[end] != 0 {
                end += 1;
            }
            if end == start {
                break;
            }
            if end - start >= 2 {
                if let Some(c) =
                    char::from_u32(slice[start] as u32).map(|ch| ch.to_ascii_uppercase())
                {
                    if c.is_ascii_uppercase() {
                        let root = [c as u16, b':' as u16, b'\\' as u16, 0u16];
                        let dtype = unsafe { GetDriveTypeW(PCWSTR(root.as_ptr())) };
                        if dtype == DRIVE_FIXED_TYPE && !drives.contains(&c) {
                            drives.push(c);
                        }
                    }
                }
            }
            start = end + 1;
        }
    }
    if drives.is_empty() {
        return vec!['C'];
    }
    drives.sort_by_key(|&c| (c != 'C', c));
    drives.truncate(MAX_DISK_DRIVES);
    drives
}

fn read_all_disks() -> ([DiskDriveInfo; MAX_DISK_DRIVES], u8) {
    let mut out = [DiskDriveInfo::default(); MAX_DISK_DRIVES];
    let mut count = 0usize;
    for letter in enumerate_fixed_drives() {
        if count >= MAX_DISK_DRIVES {
            break;
        }
        let root = [letter as u16, b':' as u16, b'\\' as u16, 0u16];
        let mut total: u64 = 0;
        let mut free: u64 = 0;
        if unsafe { GetDiskFreeSpaceExW(PCWSTR(root.as_ptr()), None, Some(&mut total), Some(&mut free)) }.is_ok()
            && total > 0
        {
            let (pct, used_gb, total_gb) = compute_disk(total, free);
            out[count] = DiskDriveInfo {
                letter,
                used_gb,
                total_gb,
                pct,
            };
            count += 1;
        }
    }
    (out, count as u8)
}

fn compute_net_rates(prev: NetSample, curr: NetSample) -> Option<(f32, f32)> {
    let dt_ms = curr.tick_ms.saturating_sub(prev.tick_ms);
    if dt_ms == 0 || dt_ms > NET_MAX_DELTA_MS {
        return None;
    }
    let dt_secs = dt_ms as f64 / 1000.0;
    let down = (curr.in_octets.saturating_sub(prev.in_octets) as f64 / dt_secs) as f32;
    let up = (curr.out_octets.saturating_sub(prev.out_octets) as f64 / dt_secs) as f32;
    Some((
        if down.is_finite() { down.max(0.0) } else { 0.0 },
        if up.is_finite() { up.max(0.0) } else { 0.0 },
    ))
}

fn read_net_sample(now_ms: u64) -> Option<NetSample> {
    let mut table: *mut MIB_IF_TABLE2 = std::ptr::null_mut();
    let res = unsafe { GetIfTable2(&mut table) };
    if res.is_err() || table.is_null() {
        return None;
    }
    let (mut hw_in, mut hw_out, mut hw_any) = (0u64, 0u64, false);
    let (mut fb_in, mut fb_out, mut fb_any) = (0u64, 0u64, false);
    unsafe {
        let count = (*table).NumEntries as usize;
        let rows = std::slice::from_raw_parts((*table).Table.as_ptr(), count);
        for row in rows {
            if row.OperStatus != IfOperStatusUp {
                continue;
            }
            if row.Type == IF_TYPE_SOFTWARE_LOOPBACK || row.Type == IF_TYPE_TUNNEL {
                continue;
            }
            let flags = row.InterfaceAndOperStatusFlags._bitfield;
            if (flags & 0x02) != 0 {
                // Skip FilterInterface rows to avoid double counting.
                continue;
            }
            if (flags & 0x01) != 0 {
                // HardwareInterface
                hw_in = hw_in.saturating_add(row.InOctets);
                hw_out = hw_out.saturating_add(row.OutOctets);
                hw_any = true;
            } else {
                fb_in = fb_in.saturating_add(row.InOctets);
                fb_out = fb_out.saturating_add(row.OutOctets);
                fb_any = true;
            }
        }
        FreeMibTable(table as *const c_void);
    }
    if hw_any {
        Some(NetSample {
            in_octets: hw_in,
            out_octets: hw_out,
            tick_ms: now_ms,
        })
    } else if fb_any {
        Some(NetSample {
            in_octets: fb_in,
            out_octets: fb_out,
            tick_ms: now_ms,
        })
    } else {
        Some(NetSample {
            in_octets: 0,
            out_octets: 0,
            tick_ms: now_ms,
        })
    }
}

pub fn format_net_rate(bps: f32) -> String {
    let v = if bps.is_finite() { bps.max(0.0) } else { 0.0 };
    const KB: f32 = 1024.0;
    const MB: f32 = KB * 1024.0;
    const GB: f32 = MB * 1024.0;
    if v >= GB {
        format!("{:.1} GB/s", v / GB)
    } else if v >= 10.0 * MB {
        format!("{:.0} MB/s", v / MB)
    } else if v >= MB {
        format!("{:.1} MB/s", v / MB)
    } else if v >= 10.0 * KB {
        format!("{:.0} KB/s", v / KB)
    } else if v >= KB {
        format!("{:.1} KB/s", v / KB)
    } else {
        format!("{:.0} B/s", v)
    }
}

pub fn format_net_rate_short(bps: f32) -> String {
    let v = if bps.is_finite() { bps.max(0.0) } else { 0.0 };
    const KB: f32 = 1024.0;
    const MB: f32 = KB * 1024.0;
    const GB: f32 = MB * 1024.0;
    if v >= GB {
        format!("{:.1}G", v / GB)
    } else if v >= 10.0 * MB {
        format!("{:.0}M", v / MB)
    } else if v >= MB {
        format!("{:.1}M", v / MB)
    } else if v >= 10.0 * KB {
        format!("{:.0}K", v / KB)
    } else if v >= 512.0 {
        format!("{:.1}K", v / KB)
    } else {
        "0K".to_string()
    }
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
    let now_ms = unsafe { GetTickCount64() };
    let uptime_secs = now_ms / 1000;
    let cpu_sample = read_cpu_sample();
    let ram_sample = read_ram_sample();
    let net_sample = read_net_sample(now_ms);

    let refresh_disks = {
        let mut state = VITALS.lock().unwrap_or_else(|e| e.into_inner());
        let refresh = !state.cached.disk_valid || state.disk_tick.is_multiple_of(5);
        state.disk_tick = state.disk_tick.wrapping_add(1);
        refresh
    };
    let disk_sample = if refresh_disks {
        Some(read_all_disks())
    } else {
        None
    };

    let mut state = VITALS.lock().unwrap_or_else(|e| e.into_inner());
    let mut snap = state.cached;
    if let Some((disks, disk_count)) = disk_sample {
        snap.disks = disks;
        snap.disk_count = disk_count;
        if disk_count > 0 {
            let primary = disks[0];
            snap.disk_pct = primary.pct;
            snap.disk_used_gb = primary.used_gb;
            snap.disk_total_gb = primary.total_gb;
            snap.disk_valid = primary.total_gb > 0.0;
        } else {
            snap.disk_valid = false;
        }
    }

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

    if let Some(curr) = net_sample {
        if let Some(prev) = state.prev_net {
            if let Some((down, up)) = compute_net_rates(prev, curr) {
                snap.net_down_bps = down;
                snap.net_up_bps = up;
                snap.net_valid = true;
                state.prev_net = Some(curr);
            } else if curr.tick_ms.saturating_sub(prev.tick_ms) > NET_MAX_DELTA_MS {
                // Reset baseline after long pause so reopening Vitals never shows a stale spike.
                snap.net_down_bps = 0.0;
                snap.net_up_bps = 0.0;
                snap.net_valid = true;
                state.prev_net = Some(curr);
            }
        } else {
            snap.net_valid = true;
            state.prev_net = Some(curr);
        }
    }

    snap.uptime_secs = uptime_secs;
    snap.valid = cpu_sample.is_some() || ram_sample.is_some() || snap.valid;
    state.cached = snap;
    snap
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

struct FindCallWindowCtx<'a> {
    target_exe: &'a str,
    target_app: Option<&'static str>,
    exact: Option<HWND>,
    fallback: Option<HWND>,
}

unsafe extern "system" fn enum_call_window_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let ctx = &mut *(lparam.0 as *mut FindCallWindowCtx<'_>);
    if !IsWindowVisible(hwnd).as_bool() {
        return BOOL(1);
    }
    let mut buf = [0u16; 2];
    if GetWindowTextW(hwnd, &mut buf) == 0 {
        return BOOL(1);
    }
    let mut pid: u32 = 0;
    GetWindowThreadProcessId(hwnd, Some(&mut pid));
    let Some(path) = process_image_path(pid) else {
        return BOOL(1);
    };
    if !ctx.target_exe.is_empty() && path.eq_ignore_ascii_case(ctx.target_exe) {
        ctx.exact = Some(hwnd);
        return BOOL(0);
    }
    if ctx.fallback.is_none() {
        if let Some(app) = ctx.target_app {
            if classify_call_app(&path) == Some(app) {
                ctx.fallback = Some(hwnd);
            }
        }
    }
    BOOL(1)
}

/// Restores and focuses the visible top-level window for the given call app.
pub fn focus_call_window(exe_path: &str) -> bool {
    let mut ctx = FindCallWindowCtx {
        target_exe: exe_path,
        target_app: classify_call_app(exe_path),
        exact: None,
        fallback: None,
    };
    unsafe {
        let _ = EnumWindows(
            Some(enum_call_window_proc),
            LPARAM(&mut ctx as *mut FindCallWindowCtx<'_> as isize),
        );
    }
    let Some(hwnd) = ctx.exact.or(ctx.fallback) else {
        return false;
    };
    crate::activate::activate(hwnd);
    true
}

// --- Quick Timer (pure state & formatting) ---

const MAX_TIMER_MS: u64 = 99 * 60_000 + 59_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimerStatus {
    Idle,
    Running,
    Paused,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QuickTimer {
    status: TimerStatus,
    duration_ms: u64,
    remaining_ms: u64,
    end_ms: u64,
}

impl Default for QuickTimer {
    fn default() -> Self {
        Self::new()
    }
}

impl QuickTimer {
    pub const fn new() -> Self {
        Self {
            status: TimerStatus::Idle,
            duration_ms: 0,
            remaining_ms: 0,
            end_ms: 0,
        }
    }

    pub fn start_minutes(&mut self, mins: u32, now_ms: u64) {
        let dur = (mins as u64).saturating_mul(60_000).clamp(60_000, MAX_TIMER_MS);
        self.status = TimerStatus::Running;
        self.duration_ms = dur;
        self.remaining_ms = dur;
        self.end_ms = now_ms.saturating_add(dur);
    }

    pub fn add_minute(&mut self, now_ms: u64) {
        match self.status {
            TimerStatus::Idle => self.start_minutes(1, now_ms),
            TimerStatus::Running => {
                let rem = self.remaining_ms(now_ms);
                let next_rem = rem.saturating_add(60_000).min(MAX_TIMER_MS);
                self.remaining_ms = next_rem;
                self.end_ms = now_ms.saturating_add(next_rem);
                self.duration_ms = self.duration_ms.saturating_add(60_000).max(next_rem).min(MAX_TIMER_MS);
            }
            TimerStatus::Paused => {
                let next_rem = self.remaining_ms.saturating_add(60_000).min(MAX_TIMER_MS);
                self.remaining_ms = next_rem;
                self.duration_ms = self.duration_ms.saturating_add(60_000).max(next_rem).min(MAX_TIMER_MS);
            }
        }
    }

    pub fn toggle_pause(&mut self, now_ms: u64) {
        match self.status {
            TimerStatus::Idle => self.start_minutes(5, now_ms),
            TimerStatus::Running => {
                let rem = self.remaining_ms(now_ms);
                if rem == 0 {
                    self.reset();
                } else {
                    self.remaining_ms = rem;
                    self.status = TimerStatus::Paused;
                }
            }
            TimerStatus::Paused => {
                if self.remaining_ms == 0 {
                    self.reset();
                } else {
                    self.end_ms = now_ms.saturating_add(self.remaining_ms);
                    self.status = TimerStatus::Running;
                }
            }
        }
    }

    pub fn reset(&mut self) {
        *self = Self::new();
    }

    /// Returns `true` once when a running timer finishes, resetting cleanly to `Idle`.
    pub fn tick(&mut self, now_ms: u64) -> bool {
        if self.status == TimerStatus::Running && now_ms >= self.end_ms {
            self.reset();
            true
        } else {
            false
        }
    }

    pub fn status(&self) -> TimerStatus {
        self.status
    }

    pub fn is_running(&self) -> bool {
        self.status == TimerStatus::Running
    }

    pub fn is_active(&self) -> bool {
        self.status != TimerStatus::Idle
    }

    pub fn remaining_ms(&self, now_ms: u64) -> u64 {
        match self.status {
            TimerStatus::Idle => 0,
            TimerStatus::Running => self.end_ms.saturating_sub(now_ms),
            TimerStatus::Paused => self.remaining_ms,
        }
    }

    pub fn progress(&self, now_ms: u64) -> f32 {
        if self.duration_ms == 0 || !self.is_active() {
            return 0.0;
        }
        (self.remaining_ms(now_ms) as f32 / self.duration_ms as f32).clamp(0.0, 1.0)
    }
}

pub fn format_countdown(ms: u64) -> String {
    if ms == 0 {
        return "0:00".to_string();
    }
    let total_secs = ms.saturating_add(999) / 1000;
    if total_secs >= 3600 {
        let h = total_secs / 3600;
        let m = (total_secs % 3600) / 60;
        let s = total_secs % 60;
        format!("{h}:{m:02}:{s:02}")
    } else {
        let m = total_secs / 60;
        let s = total_secs % 60;
        format!("{m}:{s:02}")
    }
}

pub fn play_timer_chime() {
    unsafe {
        let _ = MessageBeep(MB_ICONASTERISK);
    }
}

// --- Drag-and-Drop File Shelf (in-memory paths & metadata only) ---

const WM_COPYGLOBALDATA: u32 = 0x0049;
pub const MAX_SHELF_ITEMS: usize = 8;

pub fn enable_drop_target(hwnd: HWND) {
    unsafe {
        DragAcceptFiles(hwnd, true);
        let _ = ChangeWindowMessageFilterEx(hwnd, WM_DROPFILES, MSGFLT_ALLOW, None);
        let _ = ChangeWindowMessageFilterEx(hwnd, WM_COPYGLOBALDATA, MSGFLT_ALLOW, None);
    }
}

const MAX_DROP_FILES: usize = 64;
const MAX_DROP_PATH_LEN: usize = 32_768;

pub fn extract_drop_files(wparam: WPARAM) -> Vec<String> {
    let hdrop = HDROP(wparam.0 as *mut core::ffi::c_void);
    let mut paths = Vec::new();
    unsafe {
        let count = (DragQueryFileW(hdrop, u32::MAX, None) as usize).min(MAX_DROP_FILES);
        paths.reserve(count);
        for i in 0..count {
            let len = DragQueryFileW(hdrop, i as u32, None) as usize;
            if len == 0 || len > MAX_DROP_PATH_LEN {
                continue;
            }
            let mut buf = vec![0u16; len + 1];
            let copied = DragQueryFileW(hdrop, i as u32, Some(&mut buf)) as usize;
            if copied > 0 {
                paths.push(String::from_utf16_lossy(&buf[..copied.min(buf.len())]));
            }
        }
        DragFinish(hdrop);
    }
    paths
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShelfItem {
    pub path: String,
    pub name: String,
    pub is_dir: bool,
    pub size_bytes: Option<u64>,
}

#[derive(Debug, Default)]
pub struct FileShelf {
    items: Vec<ShelfItem>,
}

impl FileShelf {
    pub const fn new() -> Self {
        Self { items: Vec::new() }
    }

    pub fn add_paths(&mut self, paths: &[String]) -> usize {
        let mut added = 0usize;
        for raw in paths {
            if self.items.len() >= MAX_SHELF_ITEMS {
                break;
            }
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                continue;
            }
            if self.items.iter().any(|it| it.path.eq_ignore_ascii_case(trimmed)) {
                continue;
            }
            let meta = std::fs::metadata(trimmed).ok();
            let is_dir = meta.as_ref().map(|m| m.is_dir()).unwrap_or(false);
            let size_bytes = meta.and_then(|m| if m.is_file() { Some(m.len()) } else { None });
            let name = std::path::Path::new(trimmed)
                .file_name()
                .and_then(|n| n.to_str())
                .filter(|n| !n.is_empty())
                .unwrap_or(trimmed)
                .to_string();
            self.items.push(ShelfItem {
                path: trimmed.to_string(),
                name,
                is_dir,
                size_bytes,
            });
            added += 1;
        }
        added
    }

    pub fn items(&self) -> &[ShelfItem] {
        &self.items
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn remove(&mut self, idx: usize) -> bool {
        if idx < self.items.len() {
            self.items.remove(idx);
            true
        } else {
            false
        }
    }

    pub fn clear(&mut self) {
        self.items.clear();
    }
}

pub fn format_file_size(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.1} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.0} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

pub fn build_cf_hdrop_bytes(paths: &[&str]) -> Option<Vec<u8>> {
    let mut wide_list: Vec<u16> = Vec::new();
    let mut any = false;
    for raw in paths {
        let p = raw.trim();
        if p.is_empty() {
            continue;
        }
        any = true;
        wide_list.extend(p.encode_utf16());
        wide_list.push(0);
    }
    if !any {
        return None;
    }
    wide_list.push(0);

    let header = DROPFILES {
        pFiles: size_of::<DROPFILES>() as u32,
        pt: POINT::default(),
        fNC: BOOL(0),
        fWide: BOOL(1),
    };
    let header_bytes = unsafe {
        std::slice::from_raw_parts(&header as *const DROPFILES as *const u8, size_of::<DROPFILES>())
    };
    let mut out = Vec::with_capacity(header_bytes.len() + wide_list.len() * size_of::<u16>());
    out.extend_from_slice(header_bytes);
    for unit in wide_list {
        out.extend_from_slice(&unit.to_le_bytes());
    }
    Some(out)
}

// shortcut: v1 copies as CF_HDROP on click; upgrade to COM DoDragDrop only if drag-out is requested
pub fn copy_files_to_clipboard(owner: HWND, paths: &[&str]) -> bool {
    let Some(payload) = build_cf_hdrop_bytes(paths) else {
        return false;
    };
    unsafe {
        if OpenClipboard(owner).is_err() {
            return false;
        }
        if EmptyClipboard().is_err() {
            let _ = CloseClipboard();
            return false;
        }
        let Ok(hmem) = GlobalAlloc(GMEM_MOVEABLE, payload.len()) else {
            let _ = CloseClipboard();
            return false;
        };
        let ptr = GlobalLock(hmem) as *mut u8;
        if ptr.is_null() {
            let _ = GlobalFree(HGLOBAL(hmem.0));
            let _ = CloseClipboard();
            return false;
        }
        std::ptr::copy_nonoverlapping(payload.as_ptr(), ptr, payload.len());
        let _ = GlobalUnlock(hmem);
        let ok = SetClipboardData(CF_HDROP.0 as u32, HANDLE(hmem.0)).is_ok();
        if !ok {
            let _ = GlobalFree(HGLOBAL(hmem.0));
        }
        let _ = CloseClipboard();
        ok
    }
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
    fn quick_timer_lifecycle_and_cap() {
        let mut t = QuickTimer::new();
        assert_eq!(t.status(), TimerStatus::Idle);
        assert!(!t.is_active());
        assert!(!t.is_running());
        assert_eq!(t.remaining_ms(1000), 0);
        assert_eq!(t.progress(1000), 0.0);
        assert!(!t.tick(1000));

        t.start_minutes(5, 1000);
        assert_eq!(t.status(), TimerStatus::Running);
        assert!(t.is_running());
        assert_eq!(t.remaining_ms(1000), 300_000);
        assert_eq!(t.remaining_ms(61_000), 240_000);
        assert!((t.progress(151_000) - 0.5).abs() < 1e-4);

        t.add_minute(61_000);
        assert_eq!(t.remaining_ms(61_000), 300_000);

        t.toggle_pause(121_000);
        assert_eq!(t.status(), TimerStatus::Paused);
        assert!(t.is_active());
        assert!(!t.is_running());
        assert_eq!(t.remaining_ms(999_000), 240_000);
        assert!(!t.tick(999_000));

        t.add_minute(999_000);
        assert_eq!(t.remaining_ms(999_000), 300_000);

        t.toggle_pause(1_000_000);
        assert_eq!(t.status(), TimerStatus::Running);
        assert!(!t.tick(1_299_999));
        assert!(t.tick(1_300_000));
        assert_eq!(t.status(), TimerStatus::Idle);
        assert!(!t.tick(1_300_001));

        // +1m from Idle starts a 1-minute running timer
        t.add_minute(500);
        assert_eq!(t.status(), TimerStatus::Running);
        assert_eq!(t.remaining_ms(500), 60_000);

        // toggle_pause from Idle starts 5m
        t.reset();
        t.toggle_pause(500);
        assert_eq!(t.status(), TimerStatus::Running);
        assert_eq!(t.remaining_ms(500), 300_000);

        // Cap at MAX_TIMER_MS
        t.start_minutes(200, 0);
        assert_eq!(t.remaining_ms(0), MAX_TIMER_MS);
        t.add_minute(0);
        assert_eq!(t.remaining_ms(0), MAX_TIMER_MS);
    }

    #[test]
    fn format_countdown_cases() {
        assert_eq!(format_countdown(0), "0:00");
        assert_eq!(format_countdown(1), "0:01");
        assert_eq!(format_countdown(999), "0:01");
        assert_eq!(format_countdown(1000), "0:01");
        assert_eq!(format_countdown(1001), "0:02");
        assert_eq!(format_countdown(60_000), "1:00");
        assert_eq!(format_countdown(300_000), "5:00");
        assert_eq!(format_countdown(3_661_000), "1:01:01");
    }

    #[test]
    fn file_shelf_dedup_cap_remove_and_size_format() {
        let mut shelf = FileShelf::new();
        assert!(shelf.is_empty());
        assert_eq!(shelf.add_paths(&["".to_string(), "   ".to_string()]), 0);

        let batch = vec![
            r"C:\Tmp\Report.pdf".to_string(),
            r"c:\tmp\report.pdf".to_string(),
            r"C:\Tmp\Notes.txt".to_string(),
        ];
        assert_eq!(shelf.add_paths(&batch), 2);
        assert_eq!(shelf.len(), 2);
        assert_eq!(shelf.items()[0].name, "Report.pdf");

        let extra: Vec<String> = (0..10).map(|i| format!(r"C:\Tmp\f{i}.bin")).collect();
        assert_eq!(shelf.add_paths(&extra), MAX_SHELF_ITEMS - 2);
        assert_eq!(shelf.len(), MAX_SHELF_ITEMS);

        assert!(!shelf.remove(99));
        assert!(shelf.remove(0));
        assert_eq!(shelf.len(), MAX_SHELF_ITEMS - 1);
        assert_eq!(shelf.items()[0].name, "Notes.txt");

        shelf.clear();
        assert!(shelf.is_empty());

        assert_eq!(format_file_size(512), "512 B");
        assert_eq!(format_file_size(2048), "2 KB");
        assert_eq!(format_file_size(5 * 1024 * 1024 / 2), "2.5 MB");
        assert_eq!(format_file_size(3 * 1024 * 1024 * 1024 / 2), "1.5 GB");
    }

    #[test]
    fn build_cf_hdrop_bytes_header_and_double_null() {
        assert!(build_cf_hdrop_bytes(&[]).is_none());
        assert!(build_cf_hdrop_bytes(&["", "   "]).is_none());

        let buf = build_cf_hdrop_bytes(&[r"C:\a.txt", r"D:\dir\b.png"]).expect("hdrop buffer");
        let hdr_len = size_of::<DROPFILES>();
        assert_eq!(hdr_len, 20);
        let p_files = u32::from_le_bytes(buf[0..4].try_into().unwrap());
        let f_nc = u32::from_le_bytes(buf[12..16].try_into().unwrap());
        let f_wide = u32::from_le_bytes(buf[16..20].try_into().unwrap());
        assert_eq!(p_files, 20);
        assert_eq!(f_nc, 0);
        assert_eq!(f_wide, 1);

        let u16s: Vec<u16> = buf[hdr_len..]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&c| u16::from_le_bytes(c))
            .collect();
        let mut expected: Vec<u16> = Vec::new();
        expected.extend(r"C:\a.txt".encode_utf16());
        expected.push(0);
        expected.extend(r"D:\dir\b.png".encode_utf16());
        expected.push(0);
        expected.push(0);
        assert_eq!(u16s, expected);
    }

    #[test]
    fn filetime_conversion() {
        let ft = FILETIME {
            dwLowDateTime: 0x1234_5678,
            dwHighDateTime: 0x0000_0002,
        };
        assert_eq!(filetime_to_u64(ft), 0x0000_0002_1234_5678);
    }

    #[test]
    fn net_rate_delta_and_stale_reset() {
        let prev = NetSample {
            in_octets: 1000,
            out_octets: 2000,
            tick_ms: 10_000,
        };
        let curr = NetSample {
            in_octets: 3000,
            out_octets: 2500,
            tick_ms: 11_000,
        };
        let (down, up) = compute_net_rates(prev, curr).unwrap();
        assert!((down - 2000.0).abs() < 1e-3);
        assert!((up - 500.0).abs() < 1e-3);

        // Zero delta returns None
        assert_eq!(compute_net_rates(prev, prev), None);

        // Stale delta (> NET_MAX_DELTA_MS) returns None so caller resets baseline
        let stale = NetSample {
            in_octets: 999_999,
            out_octets: 999_999,
            tick_ms: 10_000 + NET_MAX_DELTA_MS + 1,
        };
        assert_eq!(compute_net_rates(prev, stale), None);

        // Counter wrap / decrease saturates cleanly to 0
        let wrap = NetSample {
            in_octets: 100,
            out_octets: 200,
            tick_ms: 11_000,
        };
        assert_eq!(compute_net_rates(prev, wrap), Some((0.0, 0.0)));
    }

    #[test]
    fn format_net_rate_and_short_cases() {
        assert_eq!(format_net_rate(0.0), "0 B/s");
        assert_eq!(format_net_rate(420.0), "420 B/s");
        assert_eq!(format_net_rate(1.4 * 1024.0), "1.4 KB/s");
        assert_eq!(format_net_rate(48.0 * 1024.0), "48 KB/s");
        assert_eq!(format_net_rate(2.4 * 1024.0 * 1024.0), "2.4 MB/s");
        assert_eq!(format_net_rate(12.0 * 1024.0 * 1024.0), "12 MB/s");
        assert_eq!(format_net_rate(1.1 * 1024.0 * 1024.0 * 1024.0), "1.1 GB/s");
        assert_eq!(format_net_rate(-50.0), "0 B/s");
        assert_eq!(format_net_rate(f32::NAN), "0 B/s");

        assert_eq!(format_net_rate_short(0.0), "0K");
        assert_eq!(format_net_rate_short(400.0), "0K");
        assert_eq!(format_net_rate_short(4.2 * 1024.0), "4.2K");
        assert_eq!(format_net_rate_short(420.0 * 1024.0), "420K");
        assert_eq!(format_net_rate_short(2.4 * 1024.0 * 1024.0), "2.4M");
        assert_eq!(format_net_rate_short(45.0 * 1024.0 * 1024.0), "45M");
        assert_eq!(format_net_rate_short(1.1 * 1024.0 * 1024.0 * 1024.0), "1.1G");
    }
}
