use crate::config;
use crate::msg::WM_APP_INDEX_READY;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};
use windows::core::w;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::System::Com::{
    CoInitializeEx, CoTaskMemFree, CoUninitialize, COINIT_APARTMENTTHREADED,
};
use windows::Win32::UI::Shell::{
    BHID_EnumItems, IEnumShellItems, IShellItem, SHCreateItemFromParsingName,
    SIGDN_NORMALDISPLAY, SIGDN_PARENTRELATIVEPARSING,
};
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

#[derive(Clone, Debug)]
pub struct AppEntry {
    pub name: String,
    pub parsing: String,
}

#[derive(Clone, Debug)]
pub struct SettingsEntry {
    pub name: &'static str,
    pub uri: &'static str,
}

pub const SETTINGS_PAGES: &[SettingsEntry] = &[
    SettingsEntry { name: "Display", uri: "ms-settings:display" },
    SettingsEntry { name: "Sound", uri: "ms-settings:sound" },
    SettingsEntry { name: "Bluetooth", uri: "ms-settings:bluetooth" },
    SettingsEntry { name: "Wi-Fi", uri: "ms-settings:network-wifi" },
    SettingsEntry { name: "Network", uri: "ms-settings:network" },
    SettingsEntry { name: "Personalization", uri: "ms-settings:personalization" },
    SettingsEntry { name: "Background", uri: "ms-settings:personalization-background" },
    SettingsEntry { name: "Colors", uri: "ms-settings:colors" },
    SettingsEntry { name: "Themes", uri: "ms-settings:themes" },
    SettingsEntry { name: "Apps", uri: "ms-settings:appsfeatures" },
    SettingsEntry { name: "Default apps", uri: "ms-settings:defaultapps" },
    SettingsEntry { name: "Startup apps", uri: "ms-settings:startupapps" },
    SettingsEntry { name: "Accounts", uri: "ms-settings:yourinfo" },
    SettingsEntry { name: "Date & time", uri: "ms-settings:dateandtime" },
    SettingsEntry { name: "Language", uri: "ms-settings:regionlanguage" },
    SettingsEntry { name: "Privacy", uri: "ms-settings:privacy" },
    SettingsEntry { name: "Windows Update", uri: "ms-settings:windowsupdate" },
    SettingsEntry { name: "Battery", uri: "ms-settings:batterysaver" },
    SettingsEntry { name: "Power", uri: "ms-settings:powersleep" },
    SettingsEntry { name: "Storage", uri: "ms-settings:storagesense" },
    SettingsEntry { name: "Notifications", uri: "ms-settings:notifications" },
    SettingsEntry { name: "Focus", uri: "ms-settings:quiethours" },
    SettingsEntry { name: "Mouse", uri: "ms-settings:mousetouchpad" },
    SettingsEntry { name: "Keyboard", uri: "ms-settings:keyboard" },
    SettingsEntry { name: "Touchpad", uri: "ms-settings:devices-touchpad" },
    SettingsEntry { name: "Printers", uri: "ms-settings:printers" },
    SettingsEntry { name: "Taskbar", uri: "ms-settings:taskbar" },
    SettingsEntry { name: "About", uri: "ms-settings:about" },
    SettingsEntry { name: "Accessibility", uri: "ms-settings:easeofaccess" },
    SettingsEntry { name: "Gaming", uri: "ms-settings:gaming-gamebar" },
];

#[derive(Default, Serialize, Deserialize)]
struct HistoryFile {
    counts: HashMap<String, u32>,
}

static APPS: OnceLock<Arc<Mutex<Vec<AppEntry>>>> = OnceLock::new();
static PENDING: OnceLock<Arc<Mutex<Vec<AppEntry>>>> = OnceLock::new();
static LAST_INDEX: OnceLock<Mutex<Option<Instant>>> = OnceLock::new();
static INDEXING: AtomicBool = AtomicBool::new(false);
static HISTORY: OnceLock<Mutex<HashMap<String, u32>>> = OnceLock::new();

fn apps_arc() -> &'static Arc<Mutex<Vec<AppEntry>>> {
    APPS.get_or_init(|| Arc::new(Mutex::new(Vec::new())))
}

fn pending_arc() -> &'static Arc<Mutex<Vec<AppEntry>>> {
    PENDING.get_or_init(|| Arc::new(Mutex::new(Vec::new())))
}

fn history_lock() -> &'static Mutex<HashMap<String, u32>> {
    HISTORY.get_or_init(|| Mutex::new(load_history()))
}

fn history_path() -> PathBuf {
    config::app_data_dir().join("history.json")
}

fn load_history() -> HashMap<String, u32> {
    let path = history_path();
    let Ok(s) = fs::read_to_string(path) else {
        return HashMap::new();
    };
    serde_json::from_str::<HistoryFile>(&s)
        .map(|h| h.counts)
        .or_else(|_| serde_json::from_str::<HashMap<String, u32>>(&s))
        .unwrap_or_default()
}

pub fn record_launch(name: &str) {
    let key = name.to_ascii_lowercase();
    let snapshot = {
        let Ok(mut guard) = history_lock().lock() else {
            return;
        };
        let c = guard.entry(key).or_insert(0);
        *c = c.saturating_add(1);
        guard.clone()
    };
    let path = history_path();
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if let Ok(json) = serde_json::to_string_pretty(&snapshot) {
        let _ = fs::write(path, json);
    }
}

pub fn launch_count(name: &str) -> u32 {
    history_lock()
        .lock()
        .ok()
        .and_then(|g| g.get(&name.to_ascii_lowercase()).copied())
        .unwrap_or(0)
}

pub fn apps_snapshot() -> Vec<AppEntry> {
    apps_arc()
        .lock()
        .map(|g| g.clone())
        .unwrap_or_default()
}

pub fn on_index_ready() {
    if let (Ok(mut pend), Ok(mut main)) = (pending_arc().lock(), apps_arc().lock()) {
        if !pend.is_empty() {
            *main = std::mem::take(&mut *pend);
        }
    }
    if let Ok(mut ts) = LAST_INDEX.get_or_init(|| Mutex::new(None)).lock() {
        *ts = Some(Instant::now());
    }
    INDEXING.store(false, Ordering::Release);
}

pub fn refresh_if_stale(core_hwnd: HWND) {
    let stale = LAST_INDEX
        .get_or_init(|| Mutex::new(None))
        .lock()
        .ok()
        .map(|g| match *g {
            None => true,
            Some(t) => t.elapsed() > Duration::from_secs(60),
        })
        .unwrap_or(true);
    if stale {
        start_index(core_hwnd);
    }
}

struct IndexingGuard(bool);
impl Drop for IndexingGuard {
    fn drop(&mut self) {
        if self.0 {
            INDEXING.store(false, Ordering::Release);
        }
    }
}

struct ComGuard(bool);
impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.0 {
            unsafe { CoUninitialize() };
        }
    }
}

pub fn start_index(core_hwnd: HWND) {
    if INDEXING.swap(true, Ordering::AcqRel) {
        return;
    }
    let core_raw = core_hwnd.0 as isize;
    let pend = Arc::clone(pending_arc());

    if let Err(e) = thread::Builder::new()
        .name("appindex".into())
        .spawn(move || {
            let mut guard = IndexingGuard(true);
            let entries = unsafe { enumerate_apps_folder() };
            if let Ok(mut pg) = pend.lock() {
                *pg = entries;
            }
            let hwnd = HWND(core_raw as *mut core::ffi::c_void);
            if unsafe { PostMessageW(hwnd, WM_APP_INDEX_READY, WPARAM(0), LPARAM(0)).is_ok() } {
                guard.0 = false;
            }
        })
    {
        INDEXING.store(false, Ordering::Release);
        log::warn!("Failed to spawn appindex thread: {e}");
    }
}

unsafe fn enumerate_apps_folder() -> Vec<AppEntry> {
    let _com = ComGuard(CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok());
    let mut out = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();

    if let Ok(folder) = SHCreateItemFromParsingName::<_, _, IShellItem>(w!("shell:AppsFolder"), None)
    {
        if let Ok(enum_items) = folder.BindToHandler::<_, IEnumShellItems>(None, &BHID_EnumItems) {
            loop {
                let mut slot = [None];
                let mut fetched: u32 = 0;
                let hr = enum_items.Next(&mut slot, Some(&mut fetched));
                if let Some(item) = slot[0].take() {
                    let name = get_display_name(&item, SIGDN_NORMALDISPLAY);
                    let parsing = get_display_name(&item, SIGDN_PARENTRELATIVEPARSING);
                    if let (Some(n), Some(p)) = (name, parsing) {
                        let low = n.to_ascii_lowercase();
                        if !low.is_empty() && !low.contains("uninstall") && seen.insert(low) {
                            out.push(AppEntry {
                                name: n,
                                parsing: p,
                            });
                        }
                    }
                }
                if hr.is_err() || fetched == 0 {
                    break;
                }
            }
        }
    }

    out.sort_by(|a, b| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()));
    out
}

unsafe fn get_display_name(
    item: &IShellItem,
    sigdn: windows::Win32::UI::Shell::SIGDN,
) -> Option<String> {
    let pwstr = item.GetDisplayName(sigdn).ok()?;
    let s = pwstr.to_string().ok();
    CoTaskMemFree(Some(pwstr.0 as *const core::ffi::c_void));
    s.map(|v| v.trim().to_string()).filter(|v| !v.is_empty())
}

pub fn launch_app(parsing: &str) {
    let target = if parsing.to_ascii_lowercase().starts_with("shell:")
        || std::path::Path::new(parsing).exists()
    {
        parsing.to_string()
    } else {
        format!(r"shell:AppsFolder\{parsing}")
    };
    crate::launcher::open(&target);
}
