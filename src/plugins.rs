use crate::config::{app_data_dir, Config};
use crate::gfx::icons::load_custom_menubar_icon;
use crate::gfx::shapes::{
    circle, draw_ssaa_4x_shadowed, fill_path, rounded_rect, stroke_path_round,
};
use crate::launcher;
use crate::msg::WM_APP_PLUGINS_UPDATED;
use serde::{Deserialize, Serialize};
use std::ffi::c_void;
use std::fs::{self, File};
use std::io::Read;
use std::os::windows::process::CommandExt;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Condvar, Mutex, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime};
use tiny_skia::{BlendMode, Color, FilterQuality, PathBuilder, Pixmap, PixmapPaint, Transform};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const MAX_OUTPUT_BYTES: usize = 512 * 1024;
const MIN_POLL_INTERVAL_SECS: u64 = 5;
const MIN_FILE_INTERVAL_SECS: u64 = 1;
const MAX_FILE_INTERVAL_SECS: u64 = 5;
const MIN_TIMEOUT_SECS: u64 = 1;
const MAX_TIMEOUT_SECS: u64 = 60;
const POLL_WAIT_SLICE_MS: u64 = 40;

fn default_interval() -> u64 {
    60
}

fn default_timeout() -> u64 {
    10
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub enum PluginMode {
    #[default]
    Poll,
    File,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct PluginManifest {
    pub id: String,
    pub name: String,
    pub description: String,
    pub mode: PluginMode,
    #[serde(default = "default_interval")]
    pub interval_seconds: u64,
    #[serde(default = "default_timeout")]
    pub timeout_seconds: u64,
    pub command: Vec<String>,
    pub state_file: Option<String>,
}

impl Default for PluginManifest {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            description: String::new(),
            mode: PluginMode::Poll,
            interval_seconds: default_interval(),
            timeout_seconds: default_timeout(),
            command: Vec::new(),
            state_file: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DiscoveredPlugin {
    pub manifest: PluginManifest,
    pub dir: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct PluginPayload {
    pub bar: PluginBar,
    pub popover: Option<PluginPopover>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct PluginBar {
    pub icon: Option<String>,
    #[serde(default = "default_true")]
    pub template_icon: bool,
    pub text: Option<String>,
    pub tooltip: Option<String>,
}

impl Default for PluginBar {
    fn default() -> Self {
        Self {
            icon: None,
            template_icon: true,
            text: None,
            tooltip: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct PluginPopover {
    pub width: Option<f32>,
    #[serde(default)]
    pub tabs: Vec<PluginTab>,
    #[serde(default)]
    pub items: Vec<PluginItem>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct PluginTab {
    pub id: String,
    pub label: String,
    pub icon: Option<String>,
    pub badge_progress: Option<f32>,
    #[serde(default)]
    pub items: Vec<PluginItem>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum PluginItem {
    Header {
        #[serde(default)]
        title: String,
        #[serde(default)]
        subtitle: String,
        #[serde(default)]
        right: String,
    },
    Divider,
    Progress {
        #[serde(default)]
        label: String,
        #[serde(default)]
        value: f32,
        #[serde(default, rename = "leftText")]
        left_text: String,
        #[serde(default, rename = "rightText")]
        right_text: String,
        #[serde(default)]
        footnote: Option<String>,
    },
    Row {
        #[serde(default)]
        icon: Option<String>,
        #[serde(default)]
        label: String,
        #[serde(default, rename = "rightText")]
        right_text: String,
    },
    Action {
        #[serde(default)]
        icon: Option<String>,
        #[serde(default)]
        label: String,
        #[serde(default, rename = "openUrl")]
        open_url: Option<String>,
        #[serde(default, rename = "actionId")]
        action_id: Option<String>,
    },
}

#[derive(Debug, Clone)]
pub struct PluginSnapshot {
    pub id: String,
    pub name: String,
    pub dir: PathBuf,
    pub payload: Option<PluginPayload>,
    pub last_error: Option<String>,
}

pub fn plugins_dir() -> PathBuf {
    app_data_dir().join("plugins")
}

/// Discover plugin manifests from immediate subdirectories of `%APPDATA%\Canopy\plugins\`.
/// Safe to call from the settings UI without spawning any background threads.
pub fn discover_plugin_manifests() -> Vec<DiscoveredPlugin> {
    discover_plugin_manifests_in(&plugins_dir())
}

fn discover_plugin_manifests_in(root: &Path) -> Vec<DiscoveredPlugin> {
    let Ok(entries) = fs::read_dir(root) else {
        return Vec::new();
    };

    let mut out = Vec::new();
    for entry in entries.flatten() {
        let dir = entry.path();
        if !dir.is_dir() {
            continue;
        }
        let manifest_path = dir.join("plugin.json");
        if !manifest_path.is_file() {
            continue;
        }
        let folder_name = match dir.file_name().and_then(|n| n.to_str()) {
            Some(n) if !n.trim().is_empty() => n.trim().to_string(),
            _ => continue,
        };
        let raw = match read_file_bounded(&manifest_path, MAX_OUTPUT_BYTES) {
            Ok(bytes) => bytes,
            Err(e) => {
                log::warn!("Skipping plugin '{}': failed to read plugin.json ({e})", folder_name);
                continue;
            }
        };
        match parse_manifest_bytes(&raw, &folder_name) {
            Ok(manifest) => out.push(DiscoveredPlugin { manifest, dir }),
            Err(e) => {
                log::warn!("Skipping plugin '{}': invalid plugin.json ({e})", folder_name);
            }
        }
    }

    out.sort_by(|a, b| {
        a.manifest
            .name
            .to_lowercase()
            .cmp(&b.manifest.name.to_lowercase())
            .then_with(|| {
                a.manifest
                    .id
                    .to_lowercase()
                    .cmp(&b.manifest.id.to_lowercase())
            })
    });
    out
}

fn parse_manifest_bytes(bytes: &[u8], folder_name: &str) -> Result<PluginManifest, String> {
    let mut m: PluginManifest = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
    m.id = m.id.trim().to_string();
    if m.id.is_empty() {
        m.id = folder_name.to_string();
    }
    m.name = m.name.trim().to_string();
    if m.name.is_empty() {
        m.name = m.id.clone();
    }
    m.interval_seconds = match m.mode {
        PluginMode::Poll => m.interval_seconds.max(MIN_POLL_INTERVAL_SECS),
        PluginMode::File => m.interval_seconds.max(MIN_FILE_INTERVAL_SECS),
    };
    m.timeout_seconds = m.timeout_seconds.clamp(MIN_TIMEOUT_SECS, MAX_TIMEOUT_SECS);
    Ok(m)
}

fn file_check_interval(manifest: &PluginManifest) -> Duration {
    Duration::from_secs(
        manifest
            .interval_seconds
            .clamp(MIN_FILE_INTERVAL_SECS, MAX_FILE_INTERVAL_SECS),
    )
}

fn sanitize_id_for_filename(id: &str) -> String {
    let s: String = id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if s.is_empty() || s == "." || s == ".." {
        "plugin".to_string()
    } else {
        s
    }
}

fn resolve_safe_plugin_asset(plugin_dir: &Path, rel: &str) -> Option<PathBuf> {
    let trimmed = rel.trim();
    if trimmed.is_empty() {
        return None;
    }
    let rel_path = Path::new(trimmed);
    if rel_path.is_absolute() {
        return None;
    }
    for comp in rel_path.components() {
        match comp {
            Component::Normal(_) | Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    let candidate = plugin_dir.join(rel_path);
    let canon_dir = fs::canonicalize(plugin_dir).ok()?;
    let canon_target = fs::canonicalize(&candidate).ok()?;
    if canon_target.starts_with(&canon_dir) && canon_target.is_file() {
        Some(canon_target)
    } else {
        None
    }
}

fn resolve_state_file(manifest: &PluginManifest, plugin_dir: &Path) -> Option<PathBuf> {
    match manifest.state_file.as_deref().map(str::trim) {
        Some(rel) if !rel.is_empty() => {
            let rel_path = Path::new(rel);
            if rel_path.is_absolute() {
                return None;
            }
            for comp in rel_path.components() {
                match comp {
                    Component::Normal(_) | Component::CurDir => {}
                    Component::ParentDir | Component::RootDir | Component::Prefix(_) => return None,
                }
            }
            Some(plugin_dir.join(rel_path))
        }
        _ => Some(
            app_data_dir()
                .join("state")
                .join(format!("{}.json", sanitize_id_for_filename(&manifest.id))),
        ),
    }
}

fn read_file_bounded(path: &Path, limit: usize) -> Result<Vec<u8>, String> {
    let file = File::open(path).map_err(|e| e.to_string())?;
    let mut buf = Vec::new();
    file.take((limit + 1) as u64)
        .read_to_end(&mut buf)
        .map_err(|e| e.to_string())?;
    if buf.len() > limit {
        return Err(format!("file exceeds {} KB limit", limit / 1024));
    }
    Ok(buf)
}

fn validate_plugin_url(url: &str) -> Option<&str> {
    let trimmed = url.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return None;
    }
    let low = trimmed.to_ascii_lowercase();
    if low.starts_with("http://") || low.starts_with("https://") {
        Some(trimmed)
    } else {
        None
    }
}

/// Strictly validates an `http://` or `https://` URL before launching it.
pub fn open_plugin_url(url: &str) -> bool {
    let Some(valid) = validate_plugin_url(url) else {
        log::warn!("Blocked invalid plugin URL: {}", url);
        return false;
    };
    launcher::open(valid);
    true
}

struct ManagedPlugin {
    manifest: PluginManifest,
    dir: PathBuf,
    payload: Option<PluginPayload>,
    last_error: Option<String>,
    last_mtime: Option<SystemTime>,
    next_due: Instant,
    in_flight: bool,
    force_check: bool,
}

impl ManagedPlugin {
    fn matches_spec(&self, disc: &DiscoveredPlugin) -> bool {
        self.dir == disc.dir && self.manifest == disc.manifest
    }
}

struct RuntimeState {
    plugins: Vec<ManagedPlugin>,
    core_hwnd: isize,
    paused: bool,
    shutdown: bool,
    generation: u64,
}

struct Engine {
    state: Mutex<RuntimeState>,
    cvar: Condvar,
    worker: Mutex<Option<JoinHandle<()>>>,
}

static ENGINE: OnceLock<Engine> = OnceLock::new();

fn engine() -> &'static Engine {
    ENGINE.get_or_init(|| Engine {
        state: Mutex::new(RuntimeState {
            plugins: Vec::new(),
            core_hwnd: 0,
            paused: false,
            shutdown: true,
            generation: 0,
        }),
        cvar: Condvar::new(),
        worker: Mutex::new(None),
    })
}

fn post_updated(hwnd_raw: isize) {
    if hwnd_raw == 0 {
        return;
    }
    unsafe {
        let _ = PostMessageW(
            HWND(hwnd_raw as *mut c_void),
            WM_APP_PLUGINS_UPDATED,
            WPARAM(0),
            LPARAM(0),
        );
    }
}

fn enabled_plugins(cfg: &Config) -> Vec<DiscoveredPlugin> {
    if !cfg.menu_bar.plugins_enabled {
        return Vec::new();
    }
    discover_plugin_manifests()
        .into_iter()
        .filter(|d| cfg.menu_bar.is_plugin_enabled(&d.manifest.id))
        .collect()
}

pub fn init(cfg: &Config, core_hwnd: HWND) {
    reconcile(cfg, Some(core_hwnd.0 as isize));
}

pub fn on_config_changed(cfg: &Config) {
    reconcile(cfg, None);
}

pub fn set_paused(paused: bool) {
    let eng = engine();
    let Ok(mut state) = eng.state.lock() else {
        return;
    };
    if state.paused == paused {
        return;
    }
    state.paused = paused;
    if !paused {
        // Wake coordinator immediately so any overdue polls/file checks run now.
        eng.cvar.notify_all();
    }
}

pub fn shutdown() {
    let eng = engine();
    let handle = {
        let Ok(mut state) = eng.state.lock() else {
            return;
        };
        state.shutdown = true;
        state.generation = state.generation.wrapping_add(1);
        state.plugins.clear();
        state.core_hwnd = 0;
        eng.cvar.notify_all();
        drop(state);
        eng.worker.lock().ok().and_then(|mut w| w.take())
    };
    if let Some(h) = handle {
        let _ = h.join();
    }
}

pub fn snapshot() -> Vec<PluginSnapshot> {
    let Ok(state) = engine().state.lock() else {
        return Vec::new();
    };
    state
        .plugins
        .iter()
        .map(|p| PluginSnapshot {
            id: p.manifest.id.clone(),
            name: p.manifest.name.clone(),
            dir: p.dir.clone(),
            payload: p.payload.clone(),
            last_error: p.last_error.clone(),
        })
        .collect()
}

pub fn trigger_refresh(plugin_id: &str) {
    let eng = engine();
    let Ok(mut state) = eng.state.lock() else {
        return;
    };
    let now = Instant::now();
    let mut changed = false;
    for p in &mut state.plugins {
        if p.manifest.id.eq_ignore_ascii_case(plugin_id) {
            p.next_due = now;
            p.force_check = true;
            changed = true;
            break;
        }
    }
    if changed {
        eng.cvar.notify_all();
    }
}

pub fn trigger_action(plugin_id: &str, action_id: &str) {
    if action_id.eq_ignore_ascii_case("refresh") {
        trigger_refresh(plugin_id);
        return;
    }

    let (id, cmd, dir, timeout, generation) = {
        let Ok(state) = engine().state.lock() else {
            return;
        };
        let Some(p) = state
            .plugins
            .iter()
            .find(|p| p.manifest.id.eq_ignore_ascii_case(plugin_id))
        else {
            return;
        };
        if p.manifest.command.is_empty() {
            return;
        }
        let mut args = p.manifest.command.clone();
        args.push("--action".to_string());
        args.push(action_id.to_string());
        (
            p.manifest.id.clone(),
            args,
            p.dir.clone(),
            Duration::from_secs(p.manifest.timeout_seconds),
            state.generation,
        )
    };

    let _ = thread::Builder::new()
        .name("plugin-action".into())
        .spawn(move || match run_command_bounded(&cmd, &dir, timeout) {
            Ok(stdout) => {
                if stdout.iter().all(|b| b.is_ascii_whitespace()) {
                    return;
                }
                match serde_json::from_slice::<PluginPayload>(&stdout) {
                    Ok(payload) => apply_poll_result(&id, generation, Ok(payload)),
                    Err(e) => {
                        log::warn!("Plugin '{id}' action output failed to parse: {e}");
                    }
                }
            }
            Err(e) => {
                log::warn!("Plugin '{id}' action failed: {e}");
            }
        });
}

fn reconcile(cfg: &Config, new_hwnd: Option<isize>) {
    let discovered = enabled_plugins(cfg);
    let eng = engine();

    let (hwnd_to_notify, join_handle) = {
        let Ok(mut state) = eng.state.lock() else {
            return;
        };
        if let Some(h) = new_hwnd {
            state.core_hwnd = h;
        }

        let old_sig: Vec<(String, String)> = state
            .plugins
            .iter()
            .map(|p| (p.manifest.id.clone(), p.manifest.name.clone()))
            .collect();

        if discovered.is_empty() {
            let had_plugins = !state.plugins.is_empty();
            state.plugins.clear();
            state.shutdown = true;
            state.generation = state.generation.wrapping_add(1);
            let hwnd = if had_plugins { state.core_hwnd } else { 0 };
            eng.cvar.notify_all();
            drop(state);
            let handle = eng.worker.lock().ok().and_then(|mut w| w.take());
            (hwnd, handle)
        } else {
            let now = Instant::now();
            let mut old_plugins = std::mem::take(&mut state.plugins);
            let mut next_plugins = Vec::with_capacity(discovered.len());
            let mut spec_changed = old_plugins.len() != discovered.len();

            for disc in discovered {
                if let Some(pos) = old_plugins.iter().position(|p| p.matches_spec(&disc)) {
                    let existing = old_plugins.swap_remove(pos);
                    next_plugins.push(existing);
                } else {
                    spec_changed = true;
                    next_plugins.push(ManagedPlugin {
                        manifest: disc.manifest,
                        dir: disc.dir,
                        payload: None,
                        last_error: None,
                        last_mtime: None,
                        next_due: now,
                        in_flight: false,
                        force_check: true,
                    });
                }
            }

            let new_sig: Vec<(String, String)> = next_plugins
                .iter()
                .map(|p| (p.manifest.id.clone(), p.manifest.name.clone()))
                .collect();
            let list_changed = spec_changed || old_sig != new_sig;

            state.plugins = next_plugins;
            if list_changed {
                state.generation = state.generation.wrapping_add(1);
                for p in &mut state.plugins {
                    p.in_flight = false;
                    if p.payload.is_none() {
                        p.next_due = now;
                    }
                }
            }
            state.shutdown = false;
            let hwnd = if list_changed { state.core_hwnd } else { 0 };

            // Ensure exactly one shared coordinator thread is running.
            if let Ok(mut worker) = eng.worker.lock() {
                if worker.is_none() {
                    let spawn = thread::Builder::new()
                        .name("plugins-coord".into())
                        .spawn(coordinator_loop);
                    match spawn {
                        Ok(h) => *worker = Some(h),
                        Err(e) => log::warn!("Failed to spawn plugin coordinator thread: {e}"),
                    }
                }
            }

            eng.cvar.notify_all();
            (hwnd, None)
        }
    };

    if let Some(h) = join_handle {
        let _ = h.join();
    }
    if hwnd_to_notify != 0 {
        post_updated(hwnd_to_notify);
    }
}

fn coordinator_loop() {
    let eng = engine();
    loop {
        let mut due_polls: Vec<(String, Vec<String>, PathBuf, Duration, u64)> = Vec::new();
        let mut due_files: Vec<(String, PluginManifest, PathBuf, Option<SystemTime>, bool, u64)> =
            Vec::new();

        {
            let Ok(mut state) = eng.state.lock() else {
                return;
            };
            if state.shutdown || state.plugins.is_empty() {
                return;
            }
            if state.paused {
                drop(eng.cvar.wait(state));
                continue;
            }

            let now = Instant::now();
            let generation = state.generation;
            let mut next_wakeup: Option<Instant> = None;

            for p in &mut state.plugins {
                if p.in_flight {
                    continue;
                }
                if p.next_due <= now {
                    match p.manifest.mode {
                        PluginMode::Poll => {
                            if p.manifest.command.is_empty() {
                                p.last_error = Some("No command configured".to_string());
                                p.next_due = now + Duration::from_secs(p.manifest.interval_seconds);
                            } else {
                                p.in_flight = true;
                                p.force_check = false;
                                p.next_due = now + Duration::from_secs(p.manifest.interval_seconds);
                                due_polls.push((
                                    p.manifest.id.clone(),
                                    p.manifest.command.clone(),
                                    p.dir.clone(),
                                    Duration::from_secs(p.manifest.timeout_seconds),
                                    generation,
                                ));
                            }
                        }
                        PluginMode::File => {
                            let force = p.force_check;
                            p.force_check = false;
                            p.next_due = now + file_check_interval(&p.manifest);
                            due_files.push((
                                p.manifest.id.clone(),
                                p.manifest.clone(),
                                p.dir.clone(),
                                p.last_mtime,
                                force,
                                generation,
                            ));
                        }
                    }
                }
                next_wakeup = Some(match next_wakeup {
                    Some(prev) => prev.min(p.next_due),
                    None => p.next_due,
                });
            }

            if due_polls.is_empty() && due_files.is_empty() {
                match next_wakeup {
                    Some(t) => {
                        let wait = t.saturating_duration_since(Instant::now());
                        if !wait.is_zero() {
                            drop(eng.cvar.wait_timeout(state, wait));
                        }
                    }
                    None => {
                        drop(eng.cvar.wait(state));
                    }
                }
                continue;
            }
        }

        // File checks are cheap metadata probes — handle directly on coordinator thread.
        for (id, manifest, dir, last_mtime, force, generation) in due_files {
            check_file_plugin(&id, &manifest, &dir, last_mtime, force, generation);
        }

        // Spawn bounded short-lived worker per due poll command so slow plugins never block others.
        for (id, cmd, dir, timeout, generation) in due_polls {
            let worker_id = id.clone();
            let spawn = thread::Builder::new()
                .name("plugin-poll".into())
                .spawn(move || {
                    let result = run_command_bounded(&cmd, &dir, timeout).and_then(|bytes| {
                        serde_json::from_slice::<PluginPayload>(&bytes)
                            .map_err(|e| format!("invalid JSON: {e}"))
                    });
                    apply_poll_result(&worker_id, generation, result);
                });
            if let Err(e) = spawn {
                apply_poll_result(&id, generation, Err(format!("spawn failed: {e}")));
            }
        }
    }
}

fn check_file_plugin(
    id: &str,
    manifest: &PluginManifest,
    dir: &Path,
    last_mtime: Option<SystemTime>,
    force: bool,
    generation: u64,
) {
    let Some(path) = resolve_state_file(manifest, dir) else {
        apply_file_result(
            id,
            generation,
            None,
            Some(Err("Invalid stateFile path".to_string())),
        );
        return;
    };

    let meta = match fs::metadata(&path) {
        Ok(m) => m,
        Err(e) => {
            if force || last_mtime.is_some() {
                apply_file_result(
                    id,
                    generation,
                    None,
                    Some(Err(format!("State file unavailable: {e}"))),
                );
            }
            return;
        }
    };

    let mtime = meta.modified().ok();
    if !force && mtime.is_some() && mtime == last_mtime {
        return;
    }

    let parsed = read_file_bounded(&path, MAX_OUTPUT_BYTES).and_then(|bytes| {
        serde_json::from_slice::<PluginPayload>(&bytes).map_err(|e| format!("invalid JSON: {e}"))
    });
    apply_file_result(id, generation, mtime, Some(parsed));
}

fn apply_file_result(
    id: &str,
    generation: u64,
    mtime: Option<SystemTime>,
    outcome: Option<Result<PluginPayload, String>>,
) {
    let hwnd_to_notify = {
        let Ok(mut state) = engine().state.lock() else {
            return;
        };
        if state.generation != generation {
            return;
        }
        let Some(p) = state.plugins.iter_mut().find(|p| p.manifest.id == id) else {
            return;
        };
        let mut changed = false;
        if let Some(m) = mtime {
            p.last_mtime = Some(m);
        }
        if let Some(res) = outcome {
            match res {
                Ok(payload) => {
                    if p.payload.as_ref() != Some(&payload) || p.last_error.is_some() {
                        p.payload = Some(payload);
                        p.last_error = None;
                        changed = true;
                    }
                }
                Err(err) => {
                    if p.last_error.as_deref() != Some(&err) {
                        log::warn!("Plugin '{id}' file error: {err}");
                        p.last_error = Some(err);
                        changed = true;
                    }
                }
            }
        }
        if changed {
            state.core_hwnd
        } else {
            0
        }
    };

    if hwnd_to_notify != 0 {
        post_updated(hwnd_to_notify);
    }
}

fn apply_poll_result(id: &str, generation: u64, result: Result<PluginPayload, String>) {
    let eng = engine();
    let hwnd_to_notify = {
        let Ok(mut state) = eng.state.lock() else {
            return;
        };
        if state.generation != generation {
            return;
        }
        let Some(p) = state.plugins.iter_mut().find(|p| p.manifest.id == id) else {
            return;
        };
        p.in_flight = false;
        let mut changed = false;
        match result {
            Ok(payload) => {
                if p.payload.as_ref() != Some(&payload) || p.last_error.is_some() {
                    p.payload = Some(payload);
                    p.last_error = None;
                    changed = true;
                }
            }
            Err(err) => {
                if p.last_error.as_deref() != Some(&err) {
                    log::warn!("Plugin '{id}' error: {err}");
                    p.last_error = Some(err);
                    changed = true;
                }
            }
        }
        eng.cvar.notify_all();
        if changed {
            state.core_hwnd
        } else {
            0
        }
    };

    if hwnd_to_notify != 0 {
        post_updated(hwnd_to_notify);
    }
}

fn run_command_bounded(cmd: &[String], dir: &Path, timeout: Duration) -> Result<Vec<u8>, String> {
    if cmd.is_empty() || cmd[0].trim().is_empty() {
        return Err("Empty command".to_string());
    }

    let mut child = Command::new(&cmd[0])
        .args(&cmd[1..])
        .current_dir(dir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map_err(|e| format!("failed to spawn '{}': {e}", cmd[0]))?;

    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| "failed to capture stdout".to_string())?;

    let reader = thread::Builder::new()
        .name("plugin-stdout".into())
        .spawn(move || -> Result<Vec<u8>, String> {
            let mut buf = Vec::new();
            stdout
                .take((MAX_OUTPUT_BYTES + 1) as u64)
                .read_to_end(&mut buf)
                .map_err(|e| e.to_string())?;
            Ok(buf)
        })
        .map_err(|e| format!("failed to spawn stdout reader: {e}"))?;

    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    drop(reader);
                    return Err(format!("timed out after {}s", timeout.as_secs()));
                }
                thread::sleep(Duration::from_millis(POLL_WAIT_SLICE_MS));
            }
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                drop(reader);
                return Err(format!("wait failed: {e}"));
            }
        }
    };

    let bytes = reader
        .join()
        .map_err(|_| "stdout reader panicked".to_string())??;

    if bytes.len() > MAX_OUTPUT_BYTES {
        return Err(format!("output exceeded {} KB limit", MAX_OUTPUT_BYTES / 1024));
    }
    if !status.success() {
        return Err(format!("exited with status {}", status));
    }
    Ok(bytes)
}

/// Draws a built-in 4x SSAA vector icon (13 supported names) or a sandboxed local image
/// icon from `plugin_dir` into `pm` at `(x, y)` with logical/pixel size `size`.
#[allow(clippy::too_many_arguments)]
pub fn draw_plugin_icon(
    pm: &mut Pixmap,
    icon: &str,
    plugin_dir: &Path,
    template: bool,
    x: f32,
    y: f32,
    size: f32,
    color: Color,
    shadow: Option<Color>,
) -> bool {
    let key = icon.trim();
    if key.is_empty() || size <= 0.0 {
        return false;
    }
    let sz = size.round().max(1.0) as u32;
    let dx = x.round() as i32;
    let dy = y.round() as i32;

    if is_builtin_icon(key) {
        let lower = key.to_ascii_lowercase();
        draw_ssaa_4x_shadowed(pm, dx, dy, sz, sz, shadow, |hi| {
            draw_builtin_vector(hi, &lower, color);
        });
        return true;
    }

    let Some(asset_path) = resolve_safe_plugin_asset(plugin_dir, key) else {
        return false;
    };
    let Some(path_str) = asset_path.to_str() else {
        return false;
    };
    let Some(icon_pm) = load_custom_menubar_icon(path_str, sz, color, shadow, template) else {
        return false;
    };

    pm.draw_pixmap(
        dx,
        dy,
        icon_pm.as_ref(),
        &PixmapPaint {
            opacity: 1.0,
            blend_mode: BlendMode::SourceOver,
            quality: FilterQuality::Nearest,
        },
        Transform::identity(),
        None,
    );
    true
}

fn is_builtin_icon(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "sparkle"
            | "star"
            | "clock"
            | "calendar"
            | "chip"
            | "chart"
            | "refresh"
            | "settings"
            | "power"
            | "coffee"
            | "terminal"
            | "bolt"
            | "globe"
    )
}

fn draw_builtin_vector(pm: &mut Pixmap, name: &str, color: Color) {
    let s = pm.width() as f32;
    let stroke = (s * 0.088).max(1.0);
    match name {
        "sparkle" => {
            // 4-point primary star
            let mut pb = PathBuilder::new();
            pb.move_to(s * 0.48, s * 0.08);
            pb.quad_to(s * 0.50, s * 0.44, s * 0.86, s * 0.48);
            pb.quad_to(s * 0.50, s * 0.52, s * 0.48, s * 0.88);
            pb.quad_to(s * 0.46, s * 0.52, s * 0.10, s * 0.48);
            pb.quad_to(s * 0.46, s * 0.44, s * 0.48, s * 0.08);
            pb.close();
            if let Some(p) = pb.finish() {
                fill_path(pm, &p, color);
            }
            // Small secondary sparkle top-right
            let mut pb2 = PathBuilder::new();
            pb2.move_to(s * 0.80, s * 0.10);
            pb2.quad_to(s * 0.81, s * 0.21, s * 0.92, s * 0.22);
            pb2.quad_to(s * 0.81, s * 0.23, s * 0.80, s * 0.34);
            pb2.quad_to(s * 0.79, s * 0.23, s * 0.68, s * 0.22);
            pb2.quad_to(s * 0.79, s * 0.21, s * 0.80, s * 0.10);
            pb2.close();
            if let Some(p) = pb2.finish() {
                fill_path(pm, &p, color);
            }
        }
        "star" => {
            let cx = s * 0.5;
            let cy = s * 0.52;
            let outer = s * 0.42;
            let inner = s * 0.19;
            let mut pb = PathBuilder::new();
            for i in 0..10 {
                let r = if i % 2 == 0 { outer } else { inner };
                let angle = -std::f32::consts::FRAC_PI_2 + i as f32 * std::f32::consts::PI / 5.0;
                let px = cx + r * angle.cos();
                let py = cy + r * angle.sin();
                if i == 0 {
                    pb.move_to(px, py);
                } else {
                    pb.line_to(px, py);
                }
            }
            pb.close();
            if let Some(p) = pb.finish() {
                fill_path(pm, &p, color);
            }
        }
        "clock" => {
            if let Some(c) = circle(s * 0.5, s * 0.5, s * 0.39) {
                stroke_path_round(pm, &c, color, stroke);
            }
            let mut pb = PathBuilder::new();
            pb.move_to(s * 0.5, s * 0.28);
            pb.line_to(s * 0.5, s * 0.51);
            pb.line_to(s * 0.67, s * 0.61);
            if let Some(p) = pb.finish() {
                stroke_path_round(pm, &p, color, stroke * 0.92);
            }
        }
        "calendar" => {
            if let Some(r) = rounded_rect(s * 0.14, s * 0.20, s * 0.72, s * 0.68, s * 0.11) {
                stroke_path_round(pm, &r, color, stroke);
            }
            let mut pb = PathBuilder::new();
            // Header divider line
            pb.move_to(s * 0.16, s * 0.41);
            pb.line_to(s * 0.84, s * 0.41);
            // Binding rings
            pb.move_to(s * 0.34, s * 0.11);
            pb.line_to(s * 0.34, s * 0.27);
            pb.move_to(s * 0.66, s * 0.11);
            pb.line_to(s * 0.66, s * 0.27);
            if let Some(p) = pb.finish() {
                stroke_path_round(pm, &p, color, stroke);
            }
            // Date dots
            for &dx in &[0.34, 0.50, 0.66] {
                for &dy in &[0.58, 0.73] {
                    if let Some(dot) = circle(s * dx, s * dy, s * 0.045) {
                        fill_path(pm, &dot, color);
                    }
                }
            }
        }
        "chip" => {
            if let Some(body) = rounded_rect(s * 0.26, s * 0.26, s * 0.48, s * 0.48, s * 0.08) {
                stroke_path_round(pm, &body, color, stroke);
            }
            if let Some(die) = rounded_rect(s * 0.40, s * 0.40, s * 0.20, s * 0.20, s * 0.03) {
                fill_path(pm, &die, color);
            }
            let mut pb = PathBuilder::new();
            for &t in &[0.36, 0.50, 0.64] {
                // Top & bottom pins
                pb.move_to(s * t, s * 0.12);
                pb.line_to(s * t, s * 0.25);
                pb.move_to(s * t, s * 0.75);
                pb.line_to(s * t, s * 0.88);
                // Left & right pins
                pb.move_to(s * 0.12, s * t);
                pb.line_to(s * 0.25, s * t);
                pb.move_to(s * 0.75, s * t);
                pb.line_to(s * 0.88, s * t);
            }
            if let Some(p) = pb.finish() {
                stroke_path_round(pm, &p, color, stroke * 0.85);
            }
        }
        "chart" => {
            // Three ascending bars
            let bars = [
                (0.16, 0.54, 0.17, 0.30),
                (0.415, 0.34, 0.17, 0.50),
                (0.67, 0.18, 0.17, 0.66),
            ];
            for (bx, by, bw, bh) in bars {
                if let Some(r) = rounded_rect(s * bx, s * by, s * bw, s * bh, s * 0.04) {
                    fill_path(pm, &r, color);
                }
            }
            let mut pb = PathBuilder::new();
            pb.move_to(s * 0.10, s * 0.88);
            pb.line_to(s * 0.90, s * 0.88);
            if let Some(p) = pb.finish() {
                stroke_path_round(pm, &p, color, stroke * 0.8);
            }
        }
        "refresh" => {
            let cx = s * 0.5;
            let cy = s * 0.5;
            let r = s * 0.34;
            let mut pb = PathBuilder::new();
            let steps = 28;
            let start_deg = -45.0_f32;
            let end_deg = 250.0_f32;
            for i in 0..=steps {
                let t = i as f32 / steps as f32;
                let rad = (start_deg + (end_deg - start_deg) * t).to_radians();
                let px = cx + rad.cos() * r;
                let py = cy + rad.sin() * r;
                if i == 0 {
                    pb.move_to(px, py);
                } else {
                    pb.line_to(px, py);
                }
            }
            if let Some(p) = pb.finish() {
                stroke_path_round(pm, &p, color, stroke);
            }
            // Arrowhead at end_deg (-110 deg ≈ top-left pointing clockwise toward top)
            let mut ah = PathBuilder::new();
            ah.move_to(s * 0.60, s * 0.10);
            ah.line_to(s * 0.82, s * 0.28);
            ah.line_to(s * 0.56, s * 0.34);
            ah.close();
            if let Some(p) = ah.finish() {
                fill_path(pm, &p, color);
            }
        }
        "settings" => {
            let cx = s * 0.5;
            let cy = s * 0.5;
            // 8 radial gear teeth
            let mut pb = PathBuilder::new();
            for i in 0..8 {
                let angle = i as f32 * std::f32::consts::FRAC_PI_4;
                let x0 = cx + angle.cos() * (s * 0.25);
                let y0 = cy + angle.sin() * (s * 0.25);
                let x1 = cx + angle.cos() * (s * 0.42);
                let y1 = cy + angle.sin() * (s * 0.42);
                pb.move_to(x0, y0);
                pb.line_to(x1, y1);
            }
            if let Some(p) = pb.finish() {
                stroke_path_round(pm, &p, color, stroke * 1.15);
            }
            if let Some(ring) = circle(cx, cy, s * 0.27) {
                stroke_path_round(pm, &ring, color, stroke * 1.15);
            }
        }
        "power" => {
            let cx = s * 0.5;
            let cy = s * 0.53;
            let r = s * 0.34;
            let mut pb = PathBuilder::new();
            let steps = 28;
            let start_deg = -55.0_f32;
            let end_deg = 235.0_f32;
            for i in 0..=steps {
                let t = i as f32 / steps as f32;
                let rad = (start_deg + (end_deg - start_deg) * t).to_radians();
                let px = cx + rad.cos() * r;
                let py = cy + rad.sin() * r;
                if i == 0 {
                    pb.move_to(px, py);
                } else {
                    pb.line_to(px, py);
                }
            }
            if let Some(p) = pb.finish() {
                stroke_path_round(pm, &p, color, stroke);
            }
            let mut bar = PathBuilder::new();
            bar.move_to(cx, s * 0.12);
            bar.line_to(cx, s * 0.48);
            if let Some(p) = bar.finish() {
                stroke_path_round(pm, &p, color, stroke);
            }
        }
        "coffee" => {
            // Mug body
            let mut pb = PathBuilder::new();
            pb.move_to(s * 0.18, s * 0.40);
            pb.line_to(s * 0.68, s * 0.40);
            pb.line_to(s * 0.65, s * 0.72);
            pb.quad_to(s * 0.64, s * 0.84, s * 0.50, s * 0.84);
            pb.line_to(s * 0.36, s * 0.84);
            pb.quad_to(s * 0.22, s * 0.84, s * 0.21, s * 0.72);
            pb.close();
            if let Some(p) = pb.finish() {
                stroke_path_round(pm, &p, color, stroke);
            }
            // Handle
            let mut h = PathBuilder::new();
            h.move_to(s * 0.68, s * 0.47);
            h.cubic_to(s * 0.88, s * 0.47, s * 0.88, s * 0.71, s * 0.65, s * 0.71);
            if let Some(p) = h.finish() {
                stroke_path_round(pm, &p, color, stroke * 0.9);
            }
            // Steam wisps
            let mut st = PathBuilder::new();
            st.move_to(s * 0.34, s * 0.28);
            st.quad_to(s * 0.29, s * 0.20, s * 0.36, s * 0.13);
            st.move_to(s * 0.52, s * 0.28);
            st.quad_to(s * 0.47, s * 0.20, s * 0.54, s * 0.13);
            if let Some(p) = st.finish() {
                stroke_path_round(pm, &p, color, stroke * 0.75);
            }
        }
        "terminal" => {
            if let Some(frame) = rounded_rect(s * 0.10, s * 0.18, s * 0.80, s * 0.64, s * 0.12) {
                stroke_path_round(pm, &frame, color, stroke);
            }
            let mut pb = PathBuilder::new();
            pb.move_to(s * 0.28, s * 0.38);
            pb.line_to(s * 0.44, s * 0.51);
            pb.line_to(s * 0.28, s * 0.64);
            pb.move_to(s * 0.51, s * 0.64);
            pb.line_to(s * 0.72, s * 0.64);
            if let Some(p) = pb.finish() {
                stroke_path_round(pm, &p, color, stroke);
            }
        }
        "bolt" => {
            let mut pb = PathBuilder::new();
            pb.move_to(s * 0.56, s * 0.08);
            pb.line_to(s * 0.22, s * 0.54);
            pb.line_to(s * 0.49, s * 0.54);
            pb.line_to(s * 0.42, s * 0.92);
            pb.line_to(s * 0.78, s * 0.44);
            pb.line_to(s * 0.51, s * 0.44);
            pb.close();
            if let Some(p) = pb.finish() {
                fill_path(pm, &p, color);
            }
        }
        "globe" => {
            let cx = s * 0.5;
            let cy = s * 0.5;
            let r = s * 0.39;
            if let Some(c) = circle(cx, cy, r) {
                stroke_path_round(pm, &c, color, stroke);
            }
            let mut pb = PathBuilder::new();
            // Equator
            pb.move_to(cx - r, cy);
            pb.line_to(cx + r, cy);
            // Vertical axis ellipse (left and right arcs)
            pb.move_to(cx, cy - r);
            pb.cubic_to(
                cx - r * 0.55,
                cy - r * 0.55,
                cx - r * 0.55,
                cy + r * 0.55,
                cx,
                cy + r,
            );
            pb.move_to(cx, cy - r);
            pb.cubic_to(
                cx + r * 0.55,
                cy - r * 0.55,
                cx + r * 0.55,
                cy + r * 0.55,
                cx,
                cy + r,
            );
            if let Some(p) = pb.finish() {
                stroke_path_round(pm, &p, color, stroke * 0.85);
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manifest_defaults_and_modes_parse() {
        let minimal = parse_manifest_bytes(br#"{}"#, "my-plugin").expect("minimal manifest");
        assert_eq!(minimal.id, "my-plugin");
        assert_eq!(minimal.name, "my-plugin");
        assert_eq!(minimal.mode, PluginMode::Poll);
        assert_eq!(minimal.interval_seconds, 60);
        assert_eq!(minimal.timeout_seconds, 10);
        assert!(minimal.command.is_empty());
        assert_eq!(minimal.state_file, None);

        let poll_json = br#"{
            "id": "ai-usage",
            "name": "AI Usage",
            "description": "Tracks token quotas",
            "mode": "poll",
            "intervalSeconds": 1,
            "timeoutSeconds": 999,
            "command": ["python", "fetch.py"]
        }"#;
        let poll = parse_manifest_bytes(poll_json, "fallback").expect("poll manifest");
        assert_eq!(poll.id, "ai-usage");
        assert_eq!(poll.name, "AI Usage");
        assert_eq!(poll.mode, PluginMode::Poll);
        assert_eq!(poll.interval_seconds, 5);
        assert_eq!(poll.timeout_seconds, 60);
        assert_eq!(poll.command, vec!["python", "fetch.py"]);

        let file_json = br#"{
            "name": "Focus Timer",
            "mode": "file",
            "intervalSeconds": 2,
            "timeoutSeconds": 0,
            "stateFile": "state.json"
        }"#;
        let file = parse_manifest_bytes(file_json, "focus").expect("file manifest");
        assert_eq!(file.id, "focus");
        assert_eq!(file.name, "Focus Timer");
        assert_eq!(file.mode, PluginMode::File);
        assert_eq!(file.interval_seconds, 2);
        assert_eq!(file.timeout_seconds, 1);
        assert_eq!(file.state_file.as_deref(), Some("state.json"));
        assert_eq!(file_check_interval(&file), Duration::from_secs(2));
    }

    #[test]
    fn payload_parses_tabbed_ai_usage_and_simple_items() {
        let tabbed_json = r#"{
            "bar": {
                "icon": "sparkle",
                "text": "42%",
                "tooltip": "AI Usage"
            },
            "popover": {
                "width": 320,
                "tabs": [
                    {
                        "id": "claude",
                        "label": "Claude",
                        "icon": "sparkle",
                        "badgeProgress": 0.42,
                        "items": [
                            { "type": "header", "title": "Claude", "subtitle": "Pro", "right": "Updated 1m ago" },
                            { "type": "divider" },
                            { "type": "progress", "label": "Session", "value": 0.42, "leftText": "42% used", "rightText": "Resets in 2h", "footnote": "Window: 5h" },
                            { "type": "row", "icon": "chart", "label": "Tokens", "rightText": "18.4k" },
                            { "type": "action", "icon": "globe", "label": "Open Dashboard", "openUrl": "https://claude.ai" },
                            { "type": "action", "icon": "refresh", "label": "Refresh Now", "actionId": "refresh" }
                        ]
                    },
                    {
                        "id": "codex",
                        "label": "Codex",
                        "items": []
                    }
                ]
            }
        }"#;
        let tabbed: PluginPayload = serde_json::from_str(tabbed_json).expect("tabbed payload");
        assert_eq!(tabbed.bar.icon.as_deref(), Some("sparkle"));
        assert!(tabbed.bar.template_icon);
        assert_eq!(tabbed.bar.text.as_deref(), Some("42%"));
        let pop = tabbed.popover.expect("popover");
        assert_eq!(pop.width, Some(320.0));
        assert_eq!(pop.tabs.len(), 2);
        assert_eq!(pop.tabs[0].badge_progress, Some(0.42));
        assert_eq!(pop.tabs[0].items.len(), 6);
        assert!(matches!(pop.tabs[0].items[0], PluginItem::Header { .. }));
        assert!(matches!(pop.tabs[0].items[1], PluginItem::Divider));
        assert!(matches!(pop.tabs[0].items[2], PluginItem::Progress { .. }));
        assert!(matches!(pop.tabs[0].items[3], PluginItem::Row { .. }));
        assert!(matches!(pop.tabs[0].items[4], PluginItem::Action { .. }));
        assert!(matches!(pop.tabs[0].items[5], PluginItem::Action { .. }));

        let simple_json = r#"{
            "bar": { "text": "25:00", "templateIcon": false },
            "popover": {
                "items": [
                    { "type": "header", "title": "Pomodoro" },
                    { "type": "action", "label": "Pause", "actionId": "pause" }
                ]
            }
        }"#;
        let simple: PluginPayload = serde_json::from_str(simple_json).expect("simple payload");
        assert!(!simple.bar.template_icon);
        assert_eq!(simple.bar.text.as_deref(), Some("25:00"));
        let simple_pop = simple.popover.expect("simple popover");
        assert!(simple_pop.tabs.is_empty());
        assert_eq!(simple_pop.items.len(), 2);
    }

    #[test]
    fn url_validation_allows_only_http_and_https() {
        assert_eq!(
            validate_plugin_url("https://example.com/status"),
            Some("https://example.com/status")
        );
        assert_eq!(
            validate_plugin_url("  http://localhost:8080/health  "),
            Some("http://localhost:8080/health")
        );
        assert_eq!(
            validate_plugin_url("HTTPS://EXAMPLE.COM"),
            Some("HTTPS://EXAMPLE.COM")
        );
        assert_eq!(validate_plugin_url("file:///C:/Windows/System32/cmd.exe"), None);
        assert_eq!(validate_plugin_url("cmd:/c calc"), None);
        assert_eq!(validate_plugin_url("javascript:alert(1)"), None);
        assert_eq!(validate_plugin_url("ms-settings:display"), None);
        assert_eq!(validate_plugin_url("https://bad url.com"), None);
        assert_eq!(validate_plugin_url(""), None);
        assert_eq!(validate_plugin_url("   "), None);
    }

    #[test]
    fn discover_empty_dir_and_asset_traversal_guard() {
        let temp = std::env::temp_dir().join(format!(
            "canopy_plugins_test_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&temp);
        fs::create_dir_all(&temp).expect("create temp dir");
        assert!(discover_plugin_manifests_in(&temp).is_empty());

        let plugin_dir = temp.join("demo");
        fs::create_dir_all(&plugin_dir).expect("create plugin dir");
        assert_eq!(resolve_safe_plugin_asset(&plugin_dir, "../secret.png"), None);
        assert_eq!(resolve_safe_plugin_asset(&plugin_dir, r"C:\Windows\win.ini"), None);
        assert_eq!(resolve_safe_plugin_asset(&plugin_dir, ""), None);

        let _ = fs::remove_dir_all(&temp);
    }

    #[test]
    fn all_builtin_icons_render_visible_pixels() {
        let names = [
            "sparkle", "star", "clock", "calendar", "chip", "chart", "refresh", "settings",
            "power", "coffee", "terminal", "bolt", "globe",
        ];
        let dummy_dir = Path::new(".");
        for name in names {
            let mut pm = Pixmap::new(20, 20).expect("pixmap");
            let drawn = draw_plugin_icon(
                &mut pm,
                name,
                dummy_dir,
                true,
                2.0,
                2.0,
                16.0,
                Color::from_rgba8(255, 255, 255, 255),
                None,
            );
            assert!(drawn, "icon '{name}' should draw");
            let non_zero = pm.data().chunks_exact(4).any(|px| px[3] > 0);
            assert!(non_zero, "icon '{name}' should paint visible pixels");
        }
        let mut pm = Pixmap::new(20, 20).expect("pixmap");
        assert!(!draw_plugin_icon(
            &mut pm,
            "nonexistent-icon",
            dummy_dir,
            true,
            2.0,
            2.0,
            16.0,
            Color::WHITE,
            None,
        ));
    }
}
