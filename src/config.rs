use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::SystemTime;

static LAST_KNOWN_MTIME: Mutex<Option<SystemTime>> = Mutex::new(None);

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Config {
    pub theme: String,
    pub dock: DockConfig,
    pub menu_bar: MenuBarConfig,
    pub spotlight: SpotlightConfig,
    pub switcher: SwitcherConfig,
    pub win_key: String,
    pub hot_corners: HotCornersConfig,
    pub quick_look: QuickLookConfig,
    pub hide_taskbar: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct DockConfig {
    pub icon_size: i32,
    pub magnify: f32,
    pub auto_hide: bool,
    pub genie: bool,
    pub pinned: Vec<String>,
    pub show_recents: bool,
    pub downloads_stack: bool,
    pub position: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct MenuBarConfig {
    pub enabled: bool,
    pub height: i32,
    pub clock_format: String,
    #[serde(default = "default_true")]
    pub transparent: bool,
    #[serde(default)]
    pub show_bluetooth: bool,
    #[serde(default)]
    pub show_volume: bool,
    #[serde(default = "default_true")]
    pub show_wifi: bool,
    #[serde(default = "default_true")]
    pub show_app_tray: bool,
    #[serde(default = "default_true")]
    pub show_battery: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SpotlightConfig {
    pub hotkey: String,
    pub use_everything: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SwitcherConfig {
    pub enabled: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct HotCornersConfig {
    pub top_left: String,
    pub top_right: String,
    pub bottom_left: String,
    pub bottom_right: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct QuickLookConfig {
    pub enabled: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            theme: "auto".to_string(),
            dock: DockConfig::default(),
            menu_bar: MenuBarConfig::default(),
            spotlight: SpotlightConfig::default(),
            switcher: SwitcherConfig::default(),
            win_key: "start".to_string(),
            hot_corners: HotCornersConfig::default(),
            quick_look: QuickLookConfig::default(),
            hide_taskbar: true,
        }
    }
}

impl Default for DockConfig {
    fn default() -> Self {
        Self {
            icon_size: 56,
            magnify: 1.75,
            auto_hide: false,
            genie: true,
            pinned: vec![
                r"C:\Windows\explorer.exe".to_string(),
                r"shell:AppsFolder\MSEdge".to_string(),
                r"shell:AppsFolder\Microsoft.WindowsTerminal_8wekyb3d8bbwe!App".to_string(),
                r"shell:AppsFolder\windows.immersivecontrolpanel_cw5n1h2txyewy!microsoft.windows.immersivecontrolpanel".to_string(),
            ],
            show_recents: true,
            downloads_stack: true,
            position: "bottom".to_string(),
        }
    }
}

impl Default for MenuBarConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            height: 26,
            clock_format: "ddd d MMM  HH:mm".to_string(),
            transparent: true,
            show_bluetooth: false,
            show_volume: false,
            show_wifi: true,
            show_app_tray: true,
            show_battery: true,
        }
    }
}

impl Default for SpotlightConfig {
    fn default() -> Self {
        Self {
            hotkey: "Alt+Space".to_string(),
            use_everything: true,
        }
    }
}

impl Default for SwitcherConfig {
    fn default() -> Self {
        Self { enabled: true }
    }
}

impl Default for HotCornersConfig {
    fn default() -> Self {
        Self {
            top_left: "missionControl".to_string(),
            top_right: "none".to_string(),
            bottom_left: "desktop".to_string(),
            bottom_right: "lock".to_string(),
        }
    }
}

impl Default for QuickLookConfig {
    fn default() -> Self {
        Self { enabled: true }
    }
}

pub fn app_data_dir() -> PathBuf {
    let base = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("Canopy")
}

fn legacy_app_data_dir() -> PathBuf {
    let base = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("MacShell")
}

pub fn config_path() -> PathBuf {
    app_data_dir().join("config.json")
}

pub fn load_or_create() -> Config {
    let path = config_path();
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }

    if !path.exists() {
        let legacy_path = legacy_app_data_dir().join("config.json");
        if legacy_path.exists() {
            if let Err(e) = fs::copy(&legacy_path, &path) {
                log::warn!("Failed to migrate legacy config from MacShell: {e}");
            } else {
                log::info!("Migrated legacy config from MacShell to Canopy");
            }
        }
    }

    if !path.exists() {
        let cfg = Config::default();
        if let Err(e) = save(&cfg) {
            log::warn!("Failed to write default config: {e}");
        }
        return cfg;
    }

    let cfg = match fs::read_to_string(&path) {
        Ok(text) => match serde_json::from_str::<Config>(&text) {
            Ok(parsed) => parsed,
            Err(e) => {
                log::warn!("Invalid config.json ({e}); using defaults");
                Config::default()
            }
        },
        Err(e) => {
            log::warn!("Failed to read config.json ({e}); using defaults");
            Config::default()
        }
    };

    if let Ok(meta) = fs::metadata(&path) {
        if let Ok(mtime) = meta.modified() {
            if let Ok(mut guard) = LAST_KNOWN_MTIME.lock() {
                *guard = Some(mtime);
            }
        }
    }
    cfg
}

pub fn save(cfg: &Config) -> Result<(), String> {
    let path = config_path();
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let json = serde_json::to_string_pretty(cfg).map_err(|e| e.to_string())?;
    fs::write(&path, json).map_err(|e| e.to_string())?;
    if let Ok(meta) = fs::metadata(&path) {
        if let Ok(mtime) = meta.modified() {
            if let Ok(mut guard) = LAST_KNOWN_MTIME.lock() {
                *guard = Some(mtime);
            }
        }
    }
    Ok(())
}

/// Returns `Some(Config)` if config.json has a newer mtime than our last load/save.
pub fn poll_reload() -> Option<Config> {
    let path = config_path();
    let mtime = fs::metadata(&path).ok()?.modified().ok()?;
    let mut guard = LAST_KNOWN_MTIME.lock().ok()?;
    if *guard == Some(mtime) {
        return None;
    }
    *guard = Some(mtime);
    drop(guard);

    let text = fs::read_to_string(&path).ok()?;
    match serde_json::from_str::<Config>(&text) {
        Ok(cfg) => Some(cfg),
        Err(e) => {
            log::warn!("Hot reload skipped due to parse error: {e}");
            None
        }
    }
}
