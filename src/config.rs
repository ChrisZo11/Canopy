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
    #[serde(default)]
    pub notch: NotchConfig,
}

fn default_notch_width() -> i32 {
    188
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub enum NotchIdleStyle {
    #[default]
    Notch,
    Pill,
    AutoHide,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, rename_all = "camelCase")]
pub struct NotchConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub idle_style: NotchIdleStyle,
    #[serde(default = "default_notch_width")]
    pub width: i32,          // DIPs, default 188, valid 130..=320
    #[serde(default)]
    pub height: i32,         // DIPs, 0 = match menu_bar.height (min 26), else 24..=48
    #[serde(default = "default_true")]
    pub expand_on_hover: bool,
    #[serde(default = "default_true")]
    pub show_media: bool,
    #[serde(default = "default_true")]
    pub show_hud: bool,
    #[serde(default = "default_true")]
    pub album_accent: bool,
    #[serde(default)]
    pub accent_color: String, // optional "#RRGGBB", empty = auto/album
    #[serde(default = "default_true")]
    pub show_lyrics: bool,
    #[serde(default)]
    pub preferred_player: String,
    #[serde(default = "default_true")]
    pub include_other_players: bool,
    #[serde(default)]
    pub wallpaper_dir: String,
    #[serde(default)]
    pub pinned_plugin_id: String,
    #[serde(default)]
    pub lyrics_drawer_height: i32, // DIPs, 0 = default (114)
}

impl Default for NotchConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            idle_style: NotchIdleStyle::Notch,
            width: default_notch_width(),
            height: 0,
            expand_on_hover: true,
            show_media: true,
            show_hud: true,
            album_accent: true,
            accent_color: String::new(),
            show_lyrics: true,
            preferred_player: String::new(),
            include_other_players: true,
            wallpaper_dir: String::new(),
            pinned_plugin_id: String::new(),
            lyrics_drawer_height: 0,
        }
    }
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub enum TrayVisibility {
    MenuBar,
    #[default]
    #[serde(alias = "appTray")]
    Hidden,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub enum TrayIconStyle {
    #[default]
    AutoMono,
    Original,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct TrayAppRule {
    pub visibility: TrayVisibility,
    pub icon_style: TrayIconStyle,
    pub custom_icon: Option<String>,
    #[serde(default = "default_true")]
    pub custom_icon_template: bool,
    pub label: Option<String>,
}

impl Default for TrayAppRule {
    fn default() -> Self {
        Self {
            visibility: TrayVisibility::default(),
            icon_style: TrayIconStyle::default(),
            custom_icon: None,
            custom_icon_template: true,
            label: None,
        }
    }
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
    pub show_battery: bool,
    #[serde(default)]
    pub tray_rules: HashMap<String, TrayAppRule>,
    #[serde(default)]
    pub pinned_tray_order: Vec<String>,
    #[serde(default = "default_true")]
    pub plugins_enabled: bool,
    #[serde(default)]
    pub disabled_plugins: Vec<String>,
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
            notch: NotchConfig::default(),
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
            show_battery: true,
            tray_rules: HashMap::new(),
            pinned_tray_order: Vec::new(),
            plugins_enabled: true,
            disabled_plugins: Vec::new(),
        }
    }
}

impl MenuBarConfig {
    pub fn tray_rule(&self, app_id: &str) -> Option<&TrayAppRule> {
        let low = app_id.to_ascii_lowercase();
        self.tray_rules
            .get(&low)
            .or_else(|| {
                self.tray_rules
                    .iter()
                    .find(|(k, _)| k.eq_ignore_ascii_case(app_id))
                    .map(|(_, v)| v)
            })
    }

    pub fn tray_visibility(&self, app_id: &str) -> TrayVisibility {
        self.tray_rule(app_id)
            .map(|r| r.visibility)
            .unwrap_or(TrayVisibility::Hidden)
    }

    pub fn tray_icon_style(&self, app_id: &str) -> TrayIconStyle {
        self.tray_rule(app_id)
            .map(|r| r.icon_style)
            .unwrap_or(TrayIconStyle::AutoMono)
    }

    pub fn set_tray_visibility(&mut self, app_id: &str, vis: TrayVisibility, label: Option<String>) {
        let key = app_id.to_ascii_lowercase();
        let existing = if self.tray_rules.contains_key(&key) {
            None
        } else {
            self.tray_rules
                .keys()
                .find(|k| k.eq_ignore_ascii_case(app_id))
                .cloned()
        };
        let mut rule = existing
            .as_deref()
            .and_then(|k| self.tray_rules.remove(k))
            .unwrap_or_else(|| self.tray_rules.remove(&key).unwrap_or_default());
        rule.visibility = vis;
        if let Some(lbl) = label {
            rule.label = Some(lbl);
        }
        self.tray_rules.insert(key.clone(), rule);

        if vis == TrayVisibility::MenuBar {
            if !self.pinned_tray_order.iter().any(|p| p.eq_ignore_ascii_case(&key)) {
                self.pinned_tray_order.push(key);
            }
        } else {
            self.pinned_tray_order.retain(|p| !p.eq_ignore_ascii_case(&key));
        }
    }

    pub fn is_plugin_enabled(&self, plugin_id: &str) -> bool {
        self.plugins_enabled
            && !self
                .disabled_plugins
                .iter()
                .any(|p| p.eq_ignore_ascii_case(plugin_id))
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

fn sanitize(cfg: &mut Config) {
    cfg.dock.magnify = if cfg.dock.magnify.is_finite() {
        cfg.dock.magnify.clamp(1.0, 3.0)
    } else {
        DockConfig::default().magnify
    };
    cfg.dock.icon_size = cfg.dock.icon_size.clamp(24, 128);
    cfg.menu_bar.height = cfg.menu_bar.height.clamp(20, 64);
    cfg.notch.width = cfg.notch.width.clamp(130, 320);
    cfg.notch.height = if cfg.notch.height <= 0 {
        0
    } else {
        cfg.notch.height.clamp(24, 48)
    };
    cfg.notch.lyrics_drawer_height = if cfg.notch.lyrics_drawer_height <= 0 {
        0
    } else {
        cfg.notch.lyrics_drawer_height.clamp(114, 420)
    };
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

    let mut cfg = match fs::read_to_string(&path) {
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
    sanitize(&mut cfg);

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
    let tmp_path = path.with_file_name(format!("config.json.{}.tmp", std::process::id()));
    if let Err(e) = fs::write(&tmp_path, json) {
        let _ = fs::remove_file(&tmp_path);
        return Err(e.to_string());
    }
    if let Err(e) = fs::rename(&tmp_path, &path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(e.to_string());
    }
    if let Ok(meta) = fs::metadata(&path) {
        if let Ok(mtime) = meta.modified() {
            if let Ok(mut guard) = LAST_KNOWN_MTIME.lock() {
                *guard = Some(mtime);
            }
        }
    }
    Ok(())
}

/// Read-modify-write config.json so callers do not clobber unrelated changes on disk.
pub fn update(f: impl FnOnce(&mut Config)) -> Result<Config, String> {
    let mut cfg = load_or_create();
    f(&mut cfg);
    sanitize(&mut cfg);
    save(&cfg)?;
    Ok(cfg)
}

/// Returns `Some(Config)` if config.json has a newer mtime than our last load/save.
pub fn poll_reload() -> Option<Config> {
    let path = config_path();
    let mtime = fs::metadata(&path).ok()?.modified().ok()?;
    {
        let guard = LAST_KNOWN_MTIME.lock().ok()?;
        if *guard == Some(mtime) {
            return None;
        }
    }

    let text = fs::read_to_string(&path).ok()?;
    match serde_json::from_str::<Config>(&text) {
        Ok(mut cfg) => {
            sanitize(&mut cfg);
            if let Ok(mut guard) = LAST_KNOWN_MTIME.lock() {
                *guard = Some(mtime);
            }
            Some(cfg)
        }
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

    #[test]
    fn menubar_tray_rules_and_plugins_defaults_and_backward_compat() {
        let empty: Config = serde_json::from_str("{}").expect("empty config should parse");
        assert!(empty.menu_bar.tray_rules.is_empty());
        assert!(empty.menu_bar.pinned_tray_order.is_empty());
        assert!(empty.menu_bar.plugins_enabled);
        assert!(empty.menu_bar.disabled_plugins.is_empty());

        let legacy: Config = serde_json::from_str(
            r#"{"menuBar":{"enabled":true,"height":28,"clockFormat":"HH:mm","transparent":false,"showWifi":true,"showAppTray":true,"showBattery":false}}"#,
        )
        .expect("legacy menuBar should parse");
        assert!(legacy.menu_bar.tray_rules.is_empty());
        assert!(legacy.menu_bar.pinned_tray_order.is_empty());
        assert!(legacy.menu_bar.plugins_enabled);
        assert!(legacy.menu_bar.disabled_plugins.is_empty());
        assert_eq!(legacy.menu_bar.height, 28);
        assert!(!legacy.menu_bar.transparent);
        assert!(!legacy.menu_bar.show_battery);

        let partial_rule: TrayAppRule =
            serde_json::from_str(r#"{"visibility":"menuBar"}"#).expect("partial rule should parse");
        assert_eq!(partial_rule.visibility, TrayVisibility::MenuBar);
        assert_eq!(partial_rule.icon_style, TrayIconStyle::AutoMono);
        assert_eq!(partial_rule.custom_icon, None);
        assert!(partial_rule.custom_icon_template);
        assert_eq!(partial_rule.label, None);

        let legacy_app_tray_rule: TrayAppRule =
            serde_json::from_str(r#"{"visibility":"appTray"}"#)
                .expect("legacy appTray visibility should parse as Hidden");
        assert_eq!(legacy_app_tray_rule.visibility, TrayVisibility::Hidden);
    }

    #[test]
    fn menubar_tray_rules_roundtrip_and_helpers() {
        let mut mb = MenuBarConfig::default();
        assert_eq!(mb.tray_visibility("Slack.exe"), TrayVisibility::Hidden);
        assert_eq!(mb.tray_icon_style("Slack.exe"), TrayIconStyle::AutoMono);
        assert!(mb.is_plugin_enabled("weather"));

        mb.set_tray_visibility("Slack.EXE", TrayVisibility::MenuBar, Some("Slack".into()));
        assert_eq!(mb.tray_visibility("slack.exe"), TrayVisibility::MenuBar);
        assert_eq!(mb.tray_visibility("SLACK.EXE"), TrayVisibility::MenuBar);
        assert_eq!(mb.pinned_tray_order, vec!["slack.exe"]);
        assert_eq!(
            mb.tray_rule("Slack.exe").and_then(|r| r.label.as_deref()),
            Some("Slack")
        );

        // Updating without label preserves existing label and does not duplicate pinned_tray_order.
        mb.set_tray_visibility("slack.exe", TrayVisibility::MenuBar, None);
        assert_eq!(mb.pinned_tray_order, vec!["slack.exe"]);
        assert_eq!(
            mb.tray_rule("slack.exe").and_then(|r| r.label.as_deref()),
            Some("Slack")
        );

        if let Some(rule) = mb.tray_rules.get_mut("slack.exe") {
            rule.icon_style = TrayIconStyle::Original;
            rule.custom_icon = Some(r"D:\Icons\slack.png".into());
            rule.custom_icon_template = false;
        }
        assert_eq!(mb.tray_icon_style("SLACK.EXE"), TrayIconStyle::Original);

        // Mixed-case key fallback on pre-populated map.
        mb.tray_rules.insert(
            "Discord.Exe".into(),
            TrayAppRule {
                visibility: TrayVisibility::Hidden,
                icon_style: TrayIconStyle::Original,
                ..Default::default()
            },
        );
        assert_eq!(mb.tray_visibility("discord.exe"), TrayVisibility::Hidden);
        assert_eq!(mb.tray_icon_style("DISCORD.EXE"), TrayIconStyle::Original);

        mb.disabled_plugins.push("Crypto".into());
        assert!(!mb.is_plugin_enabled("crypto"));
        assert!(mb.is_plugin_enabled("weather"));

        let json = serde_json::to_string(&mb).expect("serialize menu bar");
        let back: MenuBarConfig = serde_json::from_str(&json).expect("deserialize menu bar");
        assert_eq!(back.tray_visibility("slack.exe"), TrayVisibility::MenuBar);
        assert_eq!(back.tray_icon_style("slack.exe"), TrayIconStyle::Original);
        let slack_rule = back.tray_rule("slack.exe").unwrap();
        assert_eq!(slack_rule.custom_icon.as_deref(), Some(r"D:\Icons\slack.png"));
        assert!(!slack_rule.custom_icon_template);
        assert_eq!(back.pinned_tray_order, vec!["slack.exe"]);
        assert!(!back.is_plugin_enabled("CRYPTO"));

        // Moving out of MenuBar removes from pinned_tray_order.
        mb.set_tray_visibility("SLACK.EXE", TrayVisibility::Hidden, None);
        assert_eq!(mb.tray_visibility("slack.exe"), TrayVisibility::Hidden);
        assert!(mb.pinned_tray_order.is_empty());

        mb.plugins_enabled = false;
        assert!(!mb.is_plugin_enabled("weather"));
    }

    #[test]
    fn notch_config_defaults_and_backward_compat() {
        let def = NotchConfig::default();
        assert!(def.enabled);
        assert_eq!(def.idle_style, NotchIdleStyle::Notch);
        assert_eq!(def.width, 188);
        assert_eq!(def.height, 0);
        assert!(def.expand_on_hover);
        assert!(def.show_media);
        assert!(def.show_hud);
        assert!(def.album_accent);
        assert!(def.accent_color.is_empty());
        assert!(def.show_lyrics);
        assert!(def.preferred_player.is_empty());
        assert!(def.include_other_players);
        assert!(def.pinned_plugin_id.is_empty());
        assert_eq!(def.lyrics_drawer_height, 0);

        let empty: Config = serde_json::from_str("{}").expect("empty config should parse");
        assert_eq!(empty.notch, def);

        let legacy: Config = serde_json::from_str(
            r#"{"theme":"dark","hideTaskbar":false,"menuBar":{"enabled":true,"height":28}}"#,
        )
        .expect("legacy config without notch should parse");
        assert_eq!(legacy.theme, "dark");
        assert!(!legacy.hide_taskbar);
        assert_eq!(legacy.notch, def);

        let partial: Config = serde_json::from_str(
            r#"{"notch":{"idleStyle":"pill","width":220,"showHud":false}}"#,
        )
        .expect("partial notch config should parse");
        assert!(partial.notch.enabled);
        assert_eq!(partial.notch.idle_style, NotchIdleStyle::Pill);
        assert_eq!(partial.notch.width, 220);
        assert_eq!(partial.notch.height, 0);
        assert!(partial.notch.expand_on_hover);
        assert!(partial.notch.show_media);
        assert!(!partial.notch.show_hud);
        assert!(partial.notch.album_accent);
        assert!(partial.notch.accent_color.is_empty());
        assert!(partial.notch.show_lyrics);
        assert!(partial.notch.preferred_player.is_empty());
        assert!(partial.notch.include_other_players);

        let legacy_notch: Config = serde_json::from_str(
            r##"{"notch":{"enabled":true,"idleStyle":"notch","width":200,"height":30,"expandOnHover":false,"showMedia":true,"showHud":true,"albumAccent":false,"accentColor":"#123456","showSessions":true,"showClipboardToast":false}}"##,
        )
        .expect("legacy notch config with removed showSessions/showClipboardToast should parse");
        assert_eq!(legacy_notch.notch.width, 200);
        assert_eq!(legacy_notch.notch.height, 30);
        assert!(!legacy_notch.notch.expand_on_hover);
        assert_eq!(legacy_notch.notch.accent_color, "#123456");
        assert!(legacy_notch.notch.show_lyrics);
        assert!(legacy_notch.notch.preferred_player.is_empty());
        assert!(legacy_notch.notch.include_other_players);
        assert!(legacy_notch.notch.pinned_plugin_id.is_empty());

        let pinned: Config = serde_json::from_str(r#"{"notch":{"pinnedPluginId":"ai-usage"}}"#)
            .expect("pinned plugin id should parse");
        assert_eq!(pinned.notch.pinned_plugin_id, "ai-usage");
        assert_eq!(pinned.notch.lyrics_drawer_height, 0);

        let resized: Config = serde_json::from_str(r#"{"notch":{"lyricsDrawerHeight":240}}"#)
            .expect("lyrics drawer height should parse");
        assert_eq!(resized.notch.lyrics_drawer_height, 240);
    }

    #[test]
    fn notch_config_roundtrip_all_idle_styles() {
        for (style, expected_json) in [
            (NotchIdleStyle::Notch, r#""notch""#),
            (NotchIdleStyle::Pill, r#""pill""#),
            (NotchIdleStyle::AutoHide, r#""autoHide""#),
        ] {
            let style_json = serde_json::to_string(&style).expect("serialize idle style");
            assert_eq!(style_json, expected_json);

            let cfg = Config {
                notch: NotchConfig {
                    enabled: style != NotchIdleStyle::AutoHide,
                    idle_style: style,
                    width: 240,
                    height: 32,
                    expand_on_hover: false,
                    show_media: true,
                    show_hud: false,
                    album_accent: false,
                    accent_color: "#0A84FF".to_string(),
                    show_lyrics: false,
                    preferred_player: "Spotify".to_string(),
                    include_other_players: false,
                    wallpaper_dir: r"C:\Walls".to_string(),
                    pinned_plugin_id: "ai-usage".to_string(),
                    lyrics_drawer_height: 220,
                },
                ..Config::default()
            };
            let json = serde_json::to_string(&cfg).expect("serialize config with notch");
            let back: Config =
                serde_json::from_str(&json).expect("deserialize config with notch");
            assert_eq!(back.notch, cfg.notch);
        }
    }

    #[test]
    fn sanitize_clamps_extreme_and_non_finite_values() {
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let mut cfg = Config::default();
            cfg.dock.magnify = bad;
            sanitize(&mut cfg);
            assert_eq!(cfg.dock.magnify, DockConfig::default().magnify);
        }

        let mut cfg = Config::default();
        cfg.dock.magnify = 9.0;
        cfg.dock.icon_size = 999;
        cfg.menu_bar.height = 5;
        cfg.notch.width = 1000;
        cfg.notch.height = 10;
        cfg.notch.lyrics_drawer_height = 50;
        sanitize(&mut cfg);
        assert_eq!(cfg.dock.magnify, 3.0);
        assert_eq!(cfg.dock.icon_size, 128);
        assert_eq!(cfg.menu_bar.height, 20);
        assert_eq!(cfg.notch.width, 320);
        assert_eq!(cfg.notch.height, 24);
        assert_eq!(cfg.notch.lyrics_drawer_height, 114);

        cfg.dock.magnify = 0.2;
        cfg.dock.icon_size = 4;
        cfg.menu_bar.height = 200;
        cfg.notch.width = 10;
        cfg.notch.height = -5;
        cfg.notch.lyrics_drawer_height = -1;
        sanitize(&mut cfg);
        assert_eq!(cfg.dock.magnify, 1.0);
        assert_eq!(cfg.dock.icon_size, 24);
        assert_eq!(cfg.menu_bar.height, 64);
        assert_eq!(cfg.notch.width, 130);
        assert_eq!(cfg.notch.height, 0);
        assert_eq!(cfg.notch.lyrics_drawer_height, 0);

        cfg.notch.height = 99;
        cfg.notch.lyrics_drawer_height = 999;
        sanitize(&mut cfg);
        assert_eq!(cfg.notch.height, 48);
        assert_eq!(cfg.notch.lyrics_drawer_height, 420);
    }
}
