use serde::{Deserialize, Serialize};
use std::collections::HashMap;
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
    #[serde(default)]
    pub updates: UpdatesConfig,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, rename_all = "camelCase")]
pub struct UpdatesConfig {
    #[serde(default = "default_true")]
    pub auto_check: bool,
    #[serde(default)]
    pub auto_install: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct DockConfig {
    pub icon_size: i32,
    pub magnify: f32,
    pub auto_hide: bool,
    pub genie: bool,
    pub pinned: Vec<String>,
    #[serde(default)]
    pub custom_icons: HashMap<String, String>,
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
            updates: UpdatesConfig::default(),
        }
    }
}

impl Default for UpdatesConfig {
    fn default() -> Self {
        Self {
            auto_check: true,
            auto_install: false,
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
            custom_icons: HashMap::new(),
            show_recents: true,
            downloads_stack: true,
            position: "bottom".to_string(),
        }
    }
}

impl DockConfig {
    /// Look up a user-configured custom image path for a dock entry.
    pub fn custom_icon_for(&self, entry: &str) -> Option<&str> {
        let low = entry.to_ascii_lowercase();
        self.custom_icons
            .get(&low)
            .or_else(|| self.custom_icons.get(entry))
            .or_else(|| {
                self.custom_icons
                    .iter()
                    .find(|(k, _)| k.eq_ignore_ascii_case(entry))
                    .map(|(_, v)| v)
            })
            .map(|s| s.as_str())
            .filter(|s| !s.is_empty())
    }

    /// Assign a custom image path to a dock entry (normalized lowercase key).
    pub fn set_custom_icon(&mut self, entry: &str, image_path: String) {
        self.clear_custom_icon(entry);
        self.custom_icons.insert(entry.to_ascii_lowercase(), image_path);
    }

    /// Remove any custom image mapping for a dock entry.
    pub fn clear_custom_icon(&mut self, entry: &str) -> bool {
        let before = self.custom_icons.len();
        self.custom_icons.retain(|k, _| !k.eq_ignore_ascii_case(entry));
        self.custom_icons.len() != before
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn custom_icon_helpers_are_case_insensitive() {
        let mut dock = DockConfig::default();
        assert_eq!(dock.custom_icon_for(r"C:\Apps\Test.exe"), None);

        dock.set_custom_icon(r"C:\Apps\Test.exe", r"D:\Icons\custom.png".to_string());
        assert_eq!(
            dock.custom_icon_for(r"c:\apps\test.exe"),
            Some(r"D:\Icons\custom.png")
        );

        assert!(dock.clear_custom_icon(r"C:\APPS\TEST.EXE"));
        assert!(!dock.clear_custom_icon(r"C:\Apps\Test.exe"));
        assert_eq!(dock.custom_icon_for(r"C:\Apps\Test.exe"), None);
    }

    #[test]
    fn updates_config_defaults_and_deserialize() {
        let def = UpdatesConfig::default();
        assert!(def.auto_check);
        assert!(!def.auto_install);

        let parsed: Config = serde_json::from_str("{}").expect("empty config should parse");
        assert!(parsed.updates.auto_check);
        assert!(!parsed.updates.auto_install);

        let custom: Config =
            serde_json::from_str(r#"{"updates":{"autoCheck":false,"autoInstall":true}}"#)
                .expect("updates config should parse");
        assert!(!custom.updates.auto_check);
        assert!(custom.updates.auto_install);
    }

    #[test]
    fn dock_auto_hide_defaults_false_and_deserializes() {
        assert!(!DockConfig::default().auto_hide);
        let parsed: Config = serde_json::from_str("{}").expect("empty config should parse");
        assert!(!parsed.dock.auto_hide);

        let custom: Config =
            serde_json::from_str(r#"{"dock":{"autoHide":true}}"#).expect("autoHide should parse");
        assert!(custom.dock.auto_hide);
    }
}
