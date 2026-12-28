use crate::gfx::icons;
use crate::gfx::shapes::{circle, fill_path, rounded_rect, stroke_path};
use crate::gfx::text::{draw_text, measure, FontKind};
use crate::tracker::{self, AppGroup};
use serde_json::Value;
use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::c_void;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::rc::Rc;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};
use tiny_skia::{Color, FilterQuality, Pixmap, PixmapPaint, Transform};
use windows::core::{w, PCSTR};
use windows::Win32::Foundation::{CloseHandle, HWND};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
use windows::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId;

const PIN_PREFIX: &str = "canopy-profile:";
const GUEST_PROFILE_ID: &str = "__guest__";
const PRIVATE_PROFILE_ID: &str = "__private__";
const MAX_BADGED_ICON_CACHE: usize = 64;
const MAX_CMDLINE_CACHE: usize = 256;
const MAX_EXE_DIR_CACHE: usize = 128;
const STORE_STAT_TTL: Duration = Duration::from_secs(2);
const EXE_DIR_NEGATIVE_TTL: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BrowserEngine {
    Chromium,
    Gecko,
}

impl BrowserEngine {
    fn as_str(self) -> &'static str {
        match self {
            Self::Chromium => "chromium",
            Self::Gecko => "gecko",
        }
    }

    fn parse(s: &str) -> Option<Self> {
        if s.eq_ignore_ascii_case("chromium") {
            Some(Self::Chromium)
        } else if s.eq_ignore_ascii_case("gecko") {
            Some(Self::Gecko)
        } else {
            None
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ProfileKind {
    Regular,
    Guest,
    Private,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProfilePinSpec {
    pub engine: BrowserEngine,
    pub exe: String,
    pub profile_id: String,
    pub user_data_dir: Option<String>,
    pub kind: ProfileKind,
}

fn escape_pin_field(s: &str) -> String {
    s.replace('%', "%25").replace('|', "%7C")
}

fn unescape_pin_field(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('%') {
        out.push_str(&rest[..i]);
        let tail = &rest[i..];
        if let Some(after) = tail.strip_prefix("%7C") {
            out.push('|');
            rest = after;
        } else if let Some(after) = tail.strip_prefix("%25") {
            out.push('%');
            rest = after;
        } else {
            out.push('%');
            rest = &tail[1..];
        }
    }
    out.push_str(rest);
    out
}

impl ProfilePinSpec {
    pub fn encode(&self) -> String {
        let id = match self.kind {
            ProfileKind::Guest => GUEST_PROFILE_ID,
            ProfileKind::Private => PRIVATE_PROFILE_ID,
            ProfileKind::Regular => self.profile_id.as_str(),
        };
        let mut out = format!(
            "{PIN_PREFIX}{}|{}|{}",
            self.engine.as_str(),
            escape_pin_field(self.exe.trim()),
            escape_pin_field(id),
        );
        if let Some(dir) = self.user_data_dir.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            out.push('|');
            out.push_str(&escape_pin_field(dir));
        }
        out
    }

    pub fn parse(entry: &str) -> Option<Self> {
        let trimmed = entry.trim();
        let rest = strip_prefix_ignore_ascii_case(trimmed, PIN_PREFIX)?;
        let parts: Vec<&str> = rest.split('|').collect();
        if parts.len() != 3 && parts.len() != 4 {
            return None;
        }
        let engine = BrowserEngine::parse(parts[0].trim())?;
        let exe = unescape_pin_field(parts[1].trim());
        let profile_id = unescape_pin_field(parts[2].trim());
        if exe.is_empty() || profile_id.is_empty() {
            return None;
        }
        let kind = if profile_id.eq_ignore_ascii_case(GUEST_PROFILE_ID) {
            ProfileKind::Guest
        } else if profile_id.eq_ignore_ascii_case(PRIVATE_PROFILE_ID) {
            ProfileKind::Private
        } else {
            ProfileKind::Regular
        };
        let user_data_dir = parts
            .get(3)
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .map(unescape_pin_field);

        Some(Self {
            engine,
            exe,
            profile_id,
            user_data_dir,
            kind,
        })
    }

    pub fn matches(&self, other: &Self) -> bool {
        if self.engine != other.engine || self.kind != other.kind {
            return false;
        }
        if !normalize_path(&self.exe).eq_ignore_ascii_case(&normalize_path(&other.exe)) {
            return false;
        }
        if !self.profile_id.eq_ignore_ascii_case(&other.profile_id) {
            return false;
        }
        match (&self.user_data_dir, &other.user_data_dir) {
            (None, None) => true,
            (Some(a), Some(b)) => normalize_path(a).eq_ignore_ascii_case(&normalize_path(b)),
            _ => false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProfileBadgeSpec {
    pub kind: ProfileKind,
    pub display_name: String,
    pub avatar_path: Option<String>,
    pub avatar_mtime: u64,
    pub color_rgba: [u8; 4],
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DetectedProfile {
    pub spec: ProfilePinSpec,
    pub browser_name: String,
    pub profile_name: String,
    pub is_default: bool,
    pub badge: ProfileBadgeSpec,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DockProfileResolution {
    pub spec: ProfilePinSpec,
    pub browser_name: String,
    pub profile_name: String,
    pub show_profile_identity: bool,
    pub badge: ProfileBadgeSpec,
    pub tooltip_label: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChromiumProfileMeta {
    pub dir: String,
    pub name: String,
    pub avatar_path: Option<String>,
    pub avatar_mtime: u64,
    pub color_rgba: [u8; 4],
    pub is_default: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChromiumStore {
    pub user_data_dir: PathBuf,
    pub last_used: Option<String>,
    pub profiles: Vec<ChromiumProfileMeta>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ChromiumCmdFlags {
    pub profile_dir: Option<String>,
    pub user_data_dir: Option<String>,
    pub is_guest: bool,
    pub is_private: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GeckoProfileMeta {
    pub name: String,
    pub path: PathBuf,
    pub is_default: bool,
    pub color_rgba: [u8; 4],
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GeckoCmdFlags {
    pub profile_name: Option<String>,
    pub profile_path: Option<String>,
    pub is_private: bool,
}

#[derive(Clone)]
enum CachedStoreData {
    Chromium(ChromiumStore),
    Gecko {
        base_dir: PathBuf,
        ini_text: String,
    },
}

#[derive(Clone)]
struct CachedStore {
    mtime: Option<SystemTime>,
    last_checked: Instant,
    data: Option<CachedStoreData>,
}

#[derive(Clone)]
struct CachedDirEntry {
    path: Option<PathBuf>,
    checked_at: Instant,
}

type ExeDirCache = HashMap<String, CachedDirEntry>;
type CmdlineCache = HashMap<(u32, String), Option<String>>;

static STORE_CACHE: OnceLock<Mutex<HashMap<String, CachedStore>>> = OnceLock::new();
static EXE_DATA_DIR_CACHE: OnceLock<Mutex<ExeDirCache>> = OnceLock::new();
static CMDLINE_CACHE: OnceLock<Mutex<CmdlineCache>> = OnceLock::new();

thread_local! {
    static BADGED_ICON_CACHE: RefCell<HashMap<String, Rc<Pixmap>>> = RefCell::new(HashMap::new());
}

fn store_cache() -> &'static Mutex<HashMap<String, CachedStore>> {
    STORE_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn exe_dir_cache() -> &'static Mutex<ExeDirCache> {
    EXE_DATA_DIR_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn cmdline_cache() -> &'static Mutex<CmdlineCache> {
    CMDLINE_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn get_cached_dir(key: &str) -> Option<Option<PathBuf>> {
    let guard = exe_dir_cache().lock().ok()?;
    let entry = guard.get(key)?;
    if entry.path.is_none() && entry.checked_at.elapsed() >= EXE_DIR_NEGATIVE_TTL {
        return None;
    }
    Some(entry.path.clone())
}

fn put_cached_dir(key: String, path: Option<PathBuf>) {
    if let Ok(mut guard) = exe_dir_cache().lock() {
        if guard.len() >= MAX_EXE_DIR_CACHE {
            guard.clear();
        }
        guard.insert(
            key,
            CachedDirEntry {
                path,
                checked_at: Instant::now(),
            },
        );
    }
}

pub fn clear_icon_cache() {
    BADGED_ICON_CACHE.with(|c| c.borrow_mut().clear());
}

fn strip_prefix_ignore_ascii_case<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    if s.len() >= prefix.len()
        && s.is_char_boundary(prefix.len())
        && s[..prefix.len()].eq_ignore_ascii_case(prefix)
    {
        return Some(&s[prefix.len()..]);
    }
    None
}

fn normalize_path(path: &str) -> String {
    let norm = path.trim().replace('/', "\\");
    let stripped = norm.trim_end_matches('\\');
    if stripped.len() == 2 && stripped.ends_with(':') {
        norm
    } else {
        stripped.to_string()
    }
}

fn normalize_token(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

pub fn should_show_profile_identity(
    profile_count: usize,
    is_default: bool,
    kind: ProfileKind,
) -> bool {
    kind != ProfileKind::Regular || profile_count > 1 || !is_default
}

pub fn format_dock_label(
    browser_name: &str,
    profile_name: &str,
    show_profile_identity: bool,
) -> String {
    if show_profile_identity && !profile_name.trim().is_empty() {
        format!("{browser_name} — {}", profile_name.trim())
    } else {
        browser_name.to_string()
    }
}

pub fn matches_pinned_entry(
    pinned_entry: &str,
    resolved_lnk_lower: &str,
    running_profile: Option<&DockProfileResolution>,
    running_exe: &str,
    running_aumid: Option<&str>,
) -> bool {
    if let Some(pin_spec) = ProfilePinSpec::parse(pinned_entry) {
        return running_profile.is_some_and(|rp| rp.spec.matches(&pin_spec));
    }

    // Plain browser pin stays separate from specific running profiles.
    if running_profile.is_some_and(|rp| rp.show_profile_identity) {
        return false;
    }

    let p_low = pinned_entry.to_ascii_lowercase();
    if let Some(aumid_suffix) = p_low.strip_prefix(r"shell:appsfolder\") {
        if let Some(app_aumid) = running_aumid {
            if app_aumid.to_ascii_lowercase() == aumid_suffix {
                return true;
            }
        }
        // Single-profile Edge pinned via shell:AppsFolder\MSEdge may report msedge.exe with a default profile AUMID.
        if aumid_suffix == "msedge" && exe_stem_lower(running_exe) == "msedge" {
            return true;
        }
    }
    if let Some(app_aumid) = running_aumid {
        if app_aumid.to_ascii_lowercase() == p_low {
            return true;
        }
        if let Some(pinned_family) = icons::windows_apps_package_family(pinned_entry) {
            if let Some(app_family) = app_aumid.split('!').next() {
                if app_family.eq_ignore_ascii_case(&pinned_family) {
                    return true;
                }
            }
        }
    }
    !running_exe.is_empty() && running_exe.to_ascii_lowercase() == resolved_lnk_lower
}

pub fn split_windows_cmdline(cmd: &str) -> Vec<String> {
    let mut args = Vec::new();
    let chars: Vec<char> = cmd.chars().collect();
    let mut i = 0;
    let n = chars.len();

    while i < n {
        while i < n && chars[i].is_whitespace() {
            i += 1;
        }
        if i >= n {
            break;
        }
        let mut arg = String::new();
        let mut in_quotes = false;
        while i < n {
            let c = chars[i];
            if c == '\\' {
                let mut bs = 0usize;
                while i < n && chars[i] == '\\' {
                    bs += 1;
                    i += 1;
                }
                if i < n && chars[i] == '"' {
                    for _ in 0..(bs / 2) {
                        arg.push('\\');
                    }
                    if bs.is_multiple_of(2) {
                        in_quotes = !in_quotes;
                    } else {
                        arg.push('"');
                    }
                    i += 1;
                } else {
                    for _ in 0..bs {
                        arg.push('\\');
                    }
                }
            } else if c == '"' {
                in_quotes = !in_quotes;
                i += 1;
            } else if c.is_whitespace() && !in_quotes {
                break;
            } else {
                arg.push(c);
                i += 1;
            }
        }
        args.push(arg);
    }
    args
}

pub fn quote_windows_arg(arg: &str) -> String {
    if !arg.is_empty() && !arg.chars().any(|c| c.is_whitespace() || c == '"') {
        return arg.to_string();
    }
    let mut out = String::with_capacity(arg.len() + 2);
    out.push('"');
    let mut backslashes = 0usize;
    for ch in arg.chars() {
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
    for _ in 0..backslashes * 2 {
        out.push('\\');
    }
    out.push('"');
    out
}

pub fn build_launch_command(spec: &ProfilePinSpec, new_window: bool) -> (String, String) {
    let mut parts: Vec<String> = Vec::new();
    match spec.engine {
        BrowserEngine::Chromium => {
            if let Some(dir) = spec
                .user_data_dir
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                parts.push(format!("--user-data-dir={}", quote_windows_arg(dir)));
            }
            match spec.kind {
                ProfileKind::Regular => {
                    parts.push(format!(
                        "--profile-directory={}",
                        quote_windows_arg(&spec.profile_id)
                    ));
                }
                ProfileKind::Guest => {
                    parts.push("--guest".to_string());
                }
                ProfileKind::Private => {
                    if exe_stem_lower(&spec.exe) == "msedge" {
                        parts.push("--inprivate".to_string());
                    } else {
                        parts.push("--incognito".to_string());
                    }
                }
            }
            if new_window {
                parts.push("--new-window".to_string());
            }
        }
        BrowserEngine::Gecko => match spec.kind {
            ProfileKind::Regular => {
                if let Some(name) = strip_prefix_ignore_ascii_case(&spec.profile_id, "name:") {
                    parts.push("-P".to_string());
                    parts.push(quote_windows_arg(name));
                } else if let Some(path) = strip_prefix_ignore_ascii_case(&spec.profile_id, "path:")
                {
                    parts.push("--profile".to_string());
                    parts.push(quote_windows_arg(path));
                } else {
                    parts.push("-P".to_string());
                    parts.push(quote_windows_arg(&spec.profile_id));
                }
                if new_window {
                    parts.push("-new-window".to_string());
                }
            }
            ProfileKind::Private | ProfileKind::Guest => {
                parts.push("-private-window".to_string());
            }
        },
    }
    (spec.exe.clone(), parts.join(" "))
}

pub fn launch_profile(spec: &ProfilePinSpec, new_window: bool) {
    let (exe, args) = build_launch_command(spec, new_window);
    crate::launcher::open_with_raw_args(&exe, &args);
}

pub fn launch_profile_with_files(spec: &ProfilePinSpec, files: &[String]) {
    let (exe, base_args) = build_launch_command(spec, false);
    if files.is_empty() {
        crate::launcher::open_with_raw_args(&exe, &base_args);
        return;
    }
    let file_args = crate::launcher::format_file_args(files);
    let full_args = if base_args.is_empty() {
        file_args
    } else {
        format!("{base_args} {file_args}")
    };
    crate::launcher::open_with_raw_args(&exe, &full_args);
}

pub fn parse_chromium_cmdline(cmd: &str) -> ChromiumCmdFlags {
    let mut flags = ChromiumCmdFlags::default();
    let args = split_windows_cmdline(cmd);
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        let low = a.to_ascii_lowercase();
        if low == "--guest" {
            flags.is_guest = true;
        } else if low == "--incognito" || low == "--inprivate" {
            flags.is_private = true;
        } else if let Some(val) = strip_prefix_ignore_ascii_case(a, "--profile-directory=") {
            let v = val.trim();
            if !v.is_empty() {
                flags.profile_dir = Some(v.to_string());
            }
        } else if low == "--profile-directory" {
            if let Some(next) = args.get(i + 1) {
                let v = next.trim();
                if !v.is_empty() {
                    flags.profile_dir = Some(v.to_string());
                }
                i += 1;
            }
        } else if let Some(val) = strip_prefix_ignore_ascii_case(a, "--user-data-dir=") {
            let v = val.trim();
            if !v.is_empty() {
                flags.user_data_dir = Some(v.to_string());
            }
        } else if low == "--user-data-dir" {
            if let Some(next) = args.get(i + 1) {
                let v = next.trim();
                if !v.is_empty() {
                    flags.user_data_dir = Some(v.to_string());
                }
                i += 1;
            }
        }
        i += 1;
    }
    flags
}

pub fn parse_gecko_cmdline(cmd: &str) -> GeckoCmdFlags {
    let mut flags = GeckoCmdFlags::default();
    let args = split_windows_cmdline(cmd);
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        let low = a.to_ascii_lowercase();
        if low == "-private-window" || low == "--private-window" {
            flags.is_private = true;
        } else if low == "-p" || low == "--p" {
            if let Some(next) = args.get(i + 1) {
                let v = next.trim();
                if !v.is_empty() {
                    flags.profile_name = Some(v.to_string());
                }
                i += 1;
            }
        } else if let Some(val) = strip_prefix_ignore_ascii_case(a, "--profile=")
            .or_else(|| strip_prefix_ignore_ascii_case(a, "-profile="))
        {
            let v = val.trim();
            if !v.is_empty() {
                flags.profile_path = Some(v.to_string());
            }
        } else if low == "-profile" || low == "--profile" {
            if let Some(next) = args.get(i + 1) {
                let v = next.trim();
                if !v.is_empty() {
                    flags.profile_path = Some(v.to_string());
                }
                i += 1;
            }
        }
        i += 1;
    }
    flags
}

pub fn parse_chromium_local_state(json: &str, user_data_dir: &Path) -> Option<ChromiumStore> {
    let root: Value = serde_json::from_str(json).ok()?;
    let profile_obj = root.get("profile")?.as_object()?;
    let info_cache = profile_obj.get("info_cache")?.as_object()?;
    if info_cache.is_empty() {
        return None;
    }
    let last_used = profile_obj
        .get("last_used")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    let mut profiles: Vec<ChromiumProfileMeta> = Vec::new();
    for (dir_key, entry) in info_cache {
        if dir_key.eq_ignore_ascii_case("System Profile")
            || dir_key.eq_ignore_ascii_case("Guest Profile")
        {
            continue;
        }
        let Some(obj) = entry.as_object() else {
            continue;
        };
        if obj.get("is_ephemeral").and_then(Value::as_bool) == Some(true)
            || obj
                .get("is_omitted_from_profile_list")
                .and_then(Value::as_bool)
                == Some(true)
        {
            continue;
        }
        let name = ["name", "shortcut_name", "gaia_given_name", "gaia_name"]
            .iter()
            .find_map(|field| {
                obj.get(*field)
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            })
            .unwrap_or(dir_key.as_str())
            .to_string();

        let use_gaia_picture = obj.get("use_gaia_picture").and_then(Value::as_bool);
        let profile_dir = user_data_dir.join(dir_key);
        let (avatar_path, avatar_mtime) =
            match resolve_chromium_avatar(user_data_dir, &profile_dir, obj, use_gaia_picture) {
                Some((path, mtime)) => (Some(path), mtime),
                None => (None, 0),
            };

        let color_rgba = obj
            .get("profile_highlight_color")
            .and_then(Value::as_i64)
            .and_then(argb_i64_to_rgba8)
            .or_else(|| {
                obj.get("default_avatar_fill_color")
                    .and_then(Value::as_i64)
                    .and_then(argb_i64_to_rgba8)
            })
            .unwrap_or_else(|| deterministic_profile_color(&format!("{dir_key}:{name}")));

        profiles.push(ChromiumProfileMeta {
            dir: dir_key.clone(),
            name,
            avatar_path,
            avatar_mtime,
            color_rgba,
            is_default: false,
        });
    }

    if profiles.is_empty() {
        return None;
    }

    profiles.sort_by(|a, b| {
        let a_def = a.dir.eq_ignore_ascii_case("Default");
        let b_def = b.dir.eq_ignore_ascii_case("Default");
        match (a_def, b_def) {
            (true, false) => std::cmp::Ordering::Less,
            (false, true) => std::cmp::Ordering::Greater,
            _ => a
                .name
                .to_ascii_lowercase()
                .cmp(&b.name.to_ascii_lowercase())
                .then_with(|| a.dir.to_ascii_lowercase().cmp(&b.dir.to_ascii_lowercase())),
        }
    });

    let default_idx = profiles
        .iter()
        .position(|p| p.dir.eq_ignore_ascii_case("Default"))
        .or_else(|| {
            last_used
                .as_deref()
                .and_then(|lu| profiles.iter().position(|p| p.dir.eq_ignore_ascii_case(lu)))
        })
        .unwrap_or(0);
    profiles[default_idx].is_default = true;

    Some(ChromiumStore {
        user_data_dir: user_data_dir.to_path_buf(),
        last_used,
        profiles,
    })
}

fn is_safe_relative_avatar_name(file: &str) -> bool {
    let mut comps = Path::new(file).components();
    matches!(comps.next(), Some(Component::Normal(_)))
        && comps.all(|c| matches!(c, Component::Normal(_)))
}

fn file_mtime_secs(path: &Path) -> Option<u64> {
    let meta = fs::metadata(path).ok()?;
    if !meta.is_file() {
        return None;
    }
    Some(
        meta.modified()
            .ok()
            .and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok())
            .map(|d| d.as_secs())
            .unwrap_or(0),
    )
}

fn resolve_chromium_avatar(
    user_data_dir: &Path,
    profile_dir: &Path,
    obj: &serde_json::Map<String, Value>,
    use_gaia_picture: Option<bool>,
) -> Option<(String, u64)> {
    if use_gaia_picture != Some(false) {
        if let Some(file) = obj
            .get("gaia_picture_file_name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty() && is_safe_relative_avatar_name(s))
        {
            let p = profile_dir.join(file);
            if let Some(mt) = file_mtime_secs(&p) {
                return Some((p.to_string_lossy().to_string(), mt));
            }
        }
    }

    if let Some(file) = obj
        .get("downloaded_avatar_file_name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty() && is_safe_relative_avatar_name(s))
    {
        let p = user_data_dir.join("Avatars").join(file);
        if let Some(mt) = file_mtime_secs(&p) {
            return Some((p.to_string_lossy().to_string(), mt));
        }
    }

    if use_gaia_picture != Some(false) {
        for fallback in [
            "Google Profile Picture.png",
            "Edge Profile Picture.png",
            "Account Picture.png",
        ] {
            let p = profile_dir.join(fallback);
            if let Some(mt) = file_mtime_secs(&p) {
                return Some((p.to_string_lossy().to_string(), mt));
            }
        }
    }

    None
}

pub fn argb_i64_to_rgba8(val: i64) -> Option<[u8; 4]> {
    let u = val as u32;
    let a = ((u >> 24) & 0xFF) as u8;
    let r = ((u >> 16) & 0xFF) as u8;
    let g = ((u >> 8) & 0xFF) as u8;
    let b = (u & 0xFF) as u8;
    if a < 128 {
        return None;
    }
    // Skip near-white defaults where white initial text would disappear.
    if r > 245 && g > 245 && b > 245 {
        return None;
    }
    Some([r, g, b, 255])
}

pub fn deterministic_profile_color(seed: &str) -> [u8; 4] {
    const PALETTE: &[[u8; 4]] = &[
        [10, 132, 255, 255],  // Blue
        [52, 199, 89, 255],   // Green
        [255, 149, 0, 255],   // Orange
        [175, 82, 222, 255],  // Purple
        [255, 55, 95, 255],   // Pink/Red
        [48, 176, 199, 255],  // Teal
        [94, 92, 230, 255],   // Indigo
        [255, 180, 0, 255],   // Amber
    ];
    let mut hash: u32 = 2166136261;
    for b in seed.to_ascii_lowercase().bytes() {
        hash ^= b as u32;
        hash = hash.wrapping_mul(16777619);
    }
    PALETTE[(hash as usize) % PALETTE.len()]
}

pub fn parse_gecko_application_ini(ini: &str) -> (Option<String>, Option<String>) {
    let mut section = "";
    let mut vendor = None;
    let mut name = None;
    for raw in ini.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with(';') || line.starts_with('#') {
            continue;
        }
        if let Some(sec) = line.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            section = sec.trim();
            continue;
        }
        if section.eq_ignore_ascii_case("App") {
            if let Some((k, v)) = line.split_once('=') {
                let key = k.trim();
                let val = v.trim();
                if val.is_empty() {
                    continue;
                }
                if key.eq_ignore_ascii_case("Vendor") {
                    vendor = Some(val.to_string());
                } else if key.eq_ignore_ascii_case("Name") {
                    name = Some(val.to_string());
                }
            }
        }
    }
    (vendor, name)
}

pub fn parse_gecko_profiles_ini(
    ini: &str,
    base_dir: &Path,
    install_hash: Option<&str>,
) -> Vec<GeckoProfileMeta> {
    struct RawProfile {
        name: Option<String>,
        path: Option<String>,
        is_relative: bool,
        is_default_flag: bool,
    }

    let mut profiles_raw: Vec<RawProfile> = Vec::new();
    let mut installs: Vec<(String, String)> = Vec::new();
    let mut cur_profile: Option<RawProfile> = None;
    let mut cur_install: Option<(String, Option<String>)> = None;

    let flush = |cur_p: &mut Option<RawProfile>,
                 cur_i: &mut Option<(String, Option<String>)>,
                 out_p: &mut Vec<RawProfile>,
                 out_i: &mut Vec<(String, String)>| {
        if let Some(p) = cur_p.take() {
            out_p.push(p);
        }
        if let Some((hash, Some(def_path))) = cur_i.take() {
            out_i.push((hash, def_path));
        }
    };

    for raw in ini.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with(';') || line.starts_with('#') {
            continue;
        }
        if let Some(sec) = line.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            flush(&mut cur_profile, &mut cur_install, &mut profiles_raw, &mut installs);
            let sec = sec.trim();
            if strip_prefix_ignore_ascii_case(sec, "Profile").is_some_and(|r| !r.is_empty()) {
                cur_profile = Some(RawProfile {
                    name: None,
                    path: None,
                    is_relative: true,
                    is_default_flag: false,
                });
            } else if let Some(hash) =
                strip_prefix_ignore_ascii_case(sec, "Install").filter(|r| !r.is_empty())
            {
                cur_install = Some((hash.to_string(), None));
            }
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let key = k.trim();
        let val = v.trim();
        if let Some(p) = cur_profile.as_mut() {
            if key.eq_ignore_ascii_case("Name") && !val.is_empty() {
                p.name = Some(val.to_string());
            } else if key.eq_ignore_ascii_case("Path") && !val.is_empty() {
                p.path = Some(val.to_string());
            } else if key.eq_ignore_ascii_case("IsRelative") {
                p.is_relative = val != "0";
            } else if key.eq_ignore_ascii_case("Default") {
                p.is_default_flag = val == "1";
            }
        } else if let Some((_, def)) = cur_install.as_mut() {
            if key.eq_ignore_ascii_case("Default") && !val.is_empty() {
                *def = Some(val.to_string());
            }
        }
    }
    flush(&mut cur_profile, &mut cur_install, &mut profiles_raw, &mut installs);

    let install_default_path: Option<String> = install_hash
        .and_then(|want| {
            installs
                .iter()
                .find(|(h, _)| h.eq_ignore_ascii_case(want))
                .map(|(_, p)| p.clone())
        })
        .or_else(|| installs.first().map(|(_, p)| p.clone()));

    let mut out: Vec<GeckoProfileMeta> = Vec::new();
    let mut flag_default_idx: Option<usize> = None;

    for raw in profiles_raw {
        let (Some(name), Some(raw_path)) = (raw.name, raw.path) else {
            continue;
        };
        let path_norm = raw_path.replace('/', "\\");
        let full_path = if raw.is_relative {
            base_dir.join(&path_norm)
        } else {
            PathBuf::from(&path_norm)
        };
        if raw.is_default_flag && flag_default_idx.is_none() {
            flag_default_idx = Some(out.len());
        }
        let color_rgba = deterministic_profile_color(&format!("gecko:{name}"));
        out.push(GeckoProfileMeta {
            name,
            path: full_path,
            is_default: false,
            color_rgba,
        });
    }

    if out.is_empty() {
        return out;
    }

    let default_idx = install_default_path
        .as_deref()
        .and_then(|def| {
            let def_norm = normalize_path(def);
            let def_full = normalize_path(&base_dir.join(def.replace('/', "\\")).to_string_lossy());
            out.iter().position(|p| {
                let ps = normalize_path(&p.path.to_string_lossy());
                ps.eq_ignore_ascii_case(&def_norm) || ps.eq_ignore_ascii_case(&def_full)
            })
        })
        .or(flag_default_idx)
        .unwrap_or(0);
    out[default_idx].is_default = true;
    out
}

fn exe_stem_lower(exe: &str) -> String {
    Path::new(exe)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
}

fn resolve_browser_exe_for_query(entry: &str) -> Option<String> {
    let trimmed = entry.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(spec) = ProfilePinSpec::parse(trimmed) {
        return Some(spec.exe);
    }
    if trimmed.eq_ignore_ascii_case(r"shell:AppsFolder\MSEdge") {
        for var in ["ProgramFiles(x86)", "ProgramFiles"] {
            if let Some(pf) = std::env::var_os(var) {
                let cand = PathBuf::from(pf)
                    .join("Microsoft")
                    .join("Edge")
                    .join("Application")
                    .join("msedge.exe");
                if cand.is_file() {
                    return Some(cand.to_string_lossy().to_string());
                }
            }
        }
        return None;
    }
    if Path::new(trimmed).is_file() {
        return Some(trimmed.to_string());
    }
    None
}

pub fn browser_name_for_exe(exe: &str) -> String {
    if let Some(desc) = tracker::exe_file_description(exe) {
        if !desc.trim().is_empty() {
            return desc.trim().to_string();
        }
    }
    let stem = Path::new(exe)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("Browser");
    let mut chars = stem.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => "Browser".to_string(),
    }
}

fn load_chromium_store_cached(user_data_dir: &Path) -> Option<ChromiumStore> {
    let local_state = user_data_dir.join("Local State");
    let key = format!("cr:{}", normalize_path(&local_state.to_string_lossy()).to_ascii_lowercase());
    let now = Instant::now();

    if let Ok(guard) = store_cache().lock() {
        if let Some(entry) = guard.get(&key) {
            if now.duration_since(entry.last_checked) < STORE_STAT_TTL {
                return match &entry.data {
                    Some(CachedStoreData::Chromium(s)) => Some(s.clone()),
                    _ => None,
                };
            }
        }
    }

    let mtime = fs::metadata(&local_state).ok().and_then(|m| m.modified().ok());
    if let Ok(mut guard) = store_cache().lock() {
        if let Some(entry) = guard.get_mut(&key) {
            if entry.mtime == mtime && mtime.is_some() {
                entry.last_checked = now;
                return match &entry.data {
                    Some(CachedStoreData::Chromium(s)) => Some(s.clone()),
                    _ => None,
                };
            }
        }
    }

    let parsed = fs::read_to_string(&local_state)
        .ok()
        .and_then(|text| parse_chromium_local_state(&text, user_data_dir));

    if let Ok(mut guard) = store_cache().lock() {
        guard.insert(
            key,
            CachedStore {
                mtime,
                last_checked: now,
                data: parsed.clone().map(CachedStoreData::Chromium),
            },
        );
    }
    parsed
}

fn load_gecko_profiles_cached(profiles_ini: &Path, install_hash: Option<&str>) -> Vec<GeckoProfileMeta> {
    let key = format!("gk:{}", normalize_path(&profiles_ini.to_string_lossy()).to_ascii_lowercase());
    let now = Instant::now();

    let base_and_ini = {
        let cached = store_cache().lock().ok().and_then(|g| {
            let e = g.get(&key)?;
            if now.duration_since(e.last_checked) < STORE_STAT_TTL {
                match &e.data {
                    Some(CachedStoreData::Gecko { base_dir, ini_text }) => {
                        Some(Some((base_dir.clone(), ini_text.clone())))
                    }
                    _ => Some(None),
                }
            } else {
                None
            }
        });
        if let Some(hit) = cached {
            hit
        } else {
            let mtime = fs::metadata(profiles_ini).ok().and_then(|m| m.modified().ok());
            let same_mtime = store_cache().lock().ok().and_then(|mut g| {
                let e = g.get_mut(&key)?;
                if e.mtime == mtime && mtime.is_some() {
                    e.last_checked = now;
                    match &e.data {
                        Some(CachedStoreData::Gecko { base_dir, ini_text }) => {
                            Some(Some((base_dir.clone(), ini_text.clone())))
                        }
                        _ => Some(None),
                    }
                } else {
                    None
                }
            });
            if let Some(hit) = same_mtime {
                hit
            } else {
                let base_dir = profiles_ini.parent().unwrap_or_else(|| Path::new(".")).to_path_buf();
                let ini_text = fs::read_to_string(profiles_ini).ok();
                if let Ok(mut g) = store_cache().lock() {
                    g.insert(
                        key,
                        CachedStore {
                            mtime,
                            last_checked: now,
                            data: ini_text.clone().map(|t| CachedStoreData::Gecko {
                                base_dir: base_dir.clone(),
                                ini_text: t,
                            }),
                        },
                    );
                }
                ini_text.map(|t| (base_dir, t))
            }
        }
    };

    match base_and_ini {
        Some((base_dir, ini_text)) => parse_gecko_profiles_ini(&ini_text, &base_dir, install_hash),
        None => Vec::new(),
    }
}

fn strip_icon_resource_index(resource: &str) -> &str {
    let trimmed = resource.trim().trim_matches('"');
    if let Some((path, idx)) = trimmed.rsplit_once(',') {
        let idx = idx.trim();
        if !idx.is_empty() && idx.chars().all(|c| c.is_ascii_digit() || c == '-') {
            return path.trim();
        }
    }
    trimmed
}

fn is_generic_parent_name(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "program files" | "program files (x86)" | "programs" | "local" | "roaming" | "app" | "bin"
    )
}

fn find_chromium_user_data_dir(
    exe: &str,
    explicit_dir: Option<&str>,
    relaunch_icon: Option<&str>,
) -> Option<PathBuf> {
    // 1. Explicit --user-data-dir
    if let Some(dir) = explicit_dir.map(str::trim).filter(|s| !s.is_empty()) {
        let p = PathBuf::from(dir);
        if p.join("Local State").is_file() && load_chromium_store_cached(&p).is_some() {
            return Some(p);
        }
    }

    // 2. RelaunchIconResource (often points to <User Data>\<Profile>\Google Profile.ico)
    if let Some(icon_res) = relaunch_icon {
        let icon_path = Path::new(strip_icon_resource_index(icon_res));
        for anc in [
            icon_path.parent().and_then(|p| p.parent()),
            icon_path.parent(),
        ]
        .into_iter()
        .flatten()
        {
            if anc.join("Local State").is_file() && load_chromium_store_cached(anc).is_some() {
                return Some(anc.to_path_buf());
            }
        }
    }

    let cache_key = format!("cr:{}", normalize_path(exe).to_ascii_lowercase());
    if let Some(cached) = get_cached_dir(&cache_key) {
        return cached;
    }

    let found = probe_chromium_user_data_dir(exe);
    put_cached_dir(cache_key, found.clone());
    found
}

fn probe_chromium_user_data_dir(exe: &str) -> Option<PathBuf> {
    let exe_path = Path::new(exe);
    let exe_dir = exe_path.parent()?;
    let stem = exe_path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
    let mut candidates: Vec<PathBuf> = Vec::new();

    // Portable or sibling User Data layouts
    candidates.push(exe_dir.join("User Data"));
    if let Some(parent) = exe_dir.parent() {
        candidates.push(parent.join("User Data"));
    }

    let dir_name = exe_dir.file_name().and_then(|s| s.to_str()).unwrap_or("");
    let (product, vendor) = if dir_name.eq_ignore_ascii_case("Application") {
        let prod = exe_dir
            .parent()
            .and_then(|p| p.file_name())
            .and_then(|s| s.to_str());
        let vend = exe_dir
            .parent()
            .and_then(|p| p.parent())
            .and_then(|p| p.file_name())
            .and_then(|s| s.to_str());
        (prod, vend)
    } else {
        let prod = Some(dir_name).filter(|s| !s.is_empty());
        let vend = exe_dir
            .parent()
            .and_then(|p| p.file_name())
            .and_then(|s| s.to_str());
        (prod, vend)
    };

    let product = product.filter(|p| !is_generic_parent_name(p));
    let vendor = vendor.filter(|v| !is_generic_parent_name(v));

    if let Some(local) = std::env::var_os("LOCALAPPDATA").map(PathBuf::from) {
        if let (Some(v), Some(p)) = (vendor, product) {
            candidates.push(local.join(v).join(p).join("User Data"));
        }
        if let Some(p) = product {
            candidates.push(local.join(p).join("User Data"));
            if let Some(v) = vendor {
                candidates.push(local.join(v).join(p));
            }
        }
        if !stem.is_empty() {
            candidates.push(local.join(stem).join("User Data"));
        }
    }
    if let Some(roaming) = std::env::var_os("APPDATA").map(PathBuf::from) {
        if let (Some(v), Some(p)) = (vendor, product) {
            candidates.push(roaming.join(v).join(p));
        }
        if let Some(p) = product {
            candidates.push(roaming.join(p));
        }
        if stem.eq_ignore_ascii_case("opera") {
            candidates.push(roaming.join("Opera Software").join("Opera Stable"));
        }
    }

    candidates
        .into_iter()
        .find(|cand| cand.join("Local State").is_file() && load_chromium_store_cached(cand).is_some())
}

fn find_gecko_profiles_ini(exe: &str) -> Option<PathBuf> {
    let cache_key = format!("gk:{}", normalize_path(exe).to_ascii_lowercase());
    if let Some(cached) = get_cached_dir(&cache_key) {
        return cached;
    }

    let found = probe_gecko_profiles_ini(exe);
    put_cached_dir(cache_key, found.clone());
    found
}

fn probe_gecko_profiles_ini(exe: &str) -> Option<PathBuf> {
    let exe_path = Path::new(exe);
    let exe_dir = exe_path.parent()?;
    let app_ini_path = exe_dir.join("application.ini");
    let has_gecko_marker = app_ini_path.is_file()
        || exe_dir.join("xul.dll").is_file()
        || exe_dir.join("omni.ja").is_file();
    if !has_gecko_marker {
        return None;
    }

    let roaming = std::env::var_os("APPDATA").map(PathBuf::from)?;
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Ok(text) = fs::read_to_string(&app_ini_path) {
        let (vendor, name) = parse_gecko_application_ini(&text);
        if let (Some(v), Some(n)) = (vendor.as_deref(), name.as_deref()) {
            candidates.push(roaming.join(v).join(n).join("profiles.ini"));
        }
        if let Some(n) = name.as_deref() {
            candidates.push(roaming.join(n).join("profiles.ini"));
        }
    }
    let stem = exe_path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
    if !stem.is_empty() {
        candidates.push(roaming.join(stem).join("profiles.ini"));
        candidates.push(roaming.join("Mozilla").join(stem).join("profiles.ini"));
    }

    candidates.into_iter().find(|p| p.is_file())
}

#[repr(C)]
struct UnicodeString {
    length: u16,
    maximum_length: u16,
    buffer: *const u16,
}

type NtQueryInfoProcessFn = unsafe extern "system" fn(
    process_handle: *mut c_void,
    process_information_class: u32,
    process_information: *mut c_void,
    process_information_length: u32,
    return_length: *mut u32,
) -> i32;

fn query_process_command_line(pid: u32, exe_lower: &str) -> Option<String> {
    if pid == 0 {
        return None;
    }
    let cache_key = (pid, exe_lower.to_string());
    if let Ok(guard) = cmdline_cache().lock() {
        if let Some(cached) = guard.get(&cache_key) {
            return cached.clone();
        }
    }

    let result = query_process_command_line_uncached(pid);
    if let Ok(mut guard) = cmdline_cache().lock() {
        if guard.len() >= MAX_CMDLINE_CACHE {
            guard.clear();
        }
        guard.insert(cache_key, result.clone());
    }
    result
}

fn query_process_command_line_uncached(pid: u32) -> Option<String> {
    const PROCESS_COMMAND_LINE_INFORMATION: u32 = 60;
    const STATUS_INFO_LENGTH_MISMATCH: i32 = -1073741820; // 0xC0000004
    const STATUS_BUFFER_TOO_SMALL: i32 = -1073741789; // 0xC0000023

    unsafe {
        let ntdll = GetModuleHandleW(w!("ntdll.dll")).ok()?;
        let proc_addr = GetProcAddress(ntdll, PCSTR(c"NtQueryInformationProcess".as_ptr().cast()))?;
        let nt_query: NtQueryInfoProcessFn = std::mem::transmute(proc_addr);

        let proc_h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf: Vec<u64> = vec![0u64; 512]; // 4096 bytes, 8-byte aligned
        let mut ret_len: u32 = 0;
        let mut status = nt_query(
            proc_h.0,
            PROCESS_COMMAND_LINE_INFORMATION,
            buf.as_mut_ptr() as *mut c_void,
            (buf.len() * 8) as u32,
            &mut ret_len,
        );
        if (status == STATUS_INFO_LENGTH_MISMATCH || status == STATUS_BUFFER_TOO_SMALL)
            && ret_len > (buf.len() * 8) as u32
            && ret_len <= 65_536
        {
            let words = (ret_len as usize).div_ceil(8);
            buf.resize(words, 0);
            status = nt_query(
                proc_h.0,
                PROCESS_COMMAND_LINE_INFORMATION,
                buf.as_mut_ptr() as *mut c_void,
                (buf.len() * 8) as u32,
                &mut ret_len,
            );
        }
        let _ = CloseHandle(proc_h);

        if status < 0 {
            return None;
        }
        let base = buf.as_ptr() as usize;
        let end = base + buf.len() * 8;
        if end - base < std::mem::size_of::<UnicodeString>() {
            return None;
        }
        let us = &*(buf.as_ptr() as *const UnicodeString);
        if us.buffer.is_null() || us.length == 0 {
            return None;
        }
        let str_start = us.buffer as usize;
        let str_len = us.length as usize;
        if str_start < base
            || str_start.checked_add(str_len)? > end
            || !str_len.is_multiple_of(2)
            || !str_start.is_multiple_of(std::mem::align_of::<u16>())
        {
            return None;
        }
        let slice = std::slice::from_raw_parts(us.buffer, str_len / 2);
        let cmd = String::from_utf16_lossy(slice);
        (!cmd.trim().is_empty()).then_some(cmd)
    }
}

fn title_chromium_special_kind(title: &str) -> Option<ProfileKind> {
    let t = title.trim();
    if t.ends_with(" (Guest)") || t.ends_with(" - Guest") || t.ends_with(" — Guest") {
        return Some(ProfileKind::Guest);
    }
    if t.ends_with(" (Incognito)")
        || t.ends_with(" - Incognito")
        || t.ends_with(" — Incognito")
        || t.ends_with(" [InPrivate]")
        || t.ends_with(" (InPrivate)")
        || t.ends_with(" - InPrivate")
        || t.ends_with(" — InPrivate")
    {
        return Some(ProfileKind::Private);
    }
    None
}

fn title_is_gecko_private(title: &str) -> bool {
    let low = title.trim().to_ascii_lowercase();
    low.ends_with("— private browsing")
        || low.ends_with("- private browsing")
        || low.ends_with("(private browsing)")
}

fn make_special_badge(
    kind: ProfileKind,
    engine: BrowserEngine,
    browser_exe: &str,
) -> (String, ProfileBadgeSpec) {
    match kind {
        ProfileKind::Guest => (
            "Guest".to_string(),
            ProfileBadgeSpec {
                kind,
                display_name: "Guest".to_string(),
                avatar_path: None,
                avatar_mtime: 0,
                color_rgba: [95, 99, 104, 255],
            },
        ),
        ProfileKind::Private => {
            let label = if exe_stem_lower(browser_exe) == "msedge" {
                "InPrivate"
            } else if engine == BrowserEngine::Gecko {
                "Private"
            } else {
                "Incognito"
            };
            (
                label.to_string(),
                ProfileBadgeSpec {
                    kind,
                    display_name: label.to_string(),
                    avatar_path: None,
                    avatar_mtime: 0,
                    color_rgba: [43, 45, 56, 255],
                },
            )
        }
        ProfileKind::Regular => (
            String::new(),
            ProfileBadgeSpec {
                kind,
                display_name: String::new(),
                avatar_path: None,
                avatar_mtime: 0,
                color_rgba: [10, 132, 255, 255],
            },
        ),
    }
}

fn match_chromium_profile_from_aumid<'a>(
    aumid: &str,
    profiles: &'a [ChromiumProfileMeta],
) -> Option<Result<&'a ChromiumProfileMeta, ProfileKind>> {
    let suffix = aumid.rsplit('.').next().unwrap_or(aumid);
    let norm_suffix = normalize_token(suffix);
    if norm_suffix == "guest" || norm_suffix == "guestprofile" {
        return Some(Err(ProfileKind::Guest));
    }
    if norm_suffix == "incognito" || norm_suffix == "inprivate" {
        return Some(Err(ProfileKind::Private));
    }
    for p in profiles {
        if normalize_token(&p.dir) == norm_suffix {
            return Some(Ok(p));
        }
    }
    // Check dot-separated segments from right to left for multi-segment AUMIDs (e.g., Chrome.UserData.Profile1)
    for seg in aumid.split('.').rev().skip(1) {
        let ns = normalize_token(seg);
        if ns.is_empty() {
            continue;
        }
        if let Some(p) = profiles.iter().find(|p| normalize_token(&p.dir) == ns) {
            return Some(Ok(p));
        }
    }
    None
}

fn build_chromium_resolution(
    exe: &str,
    browser_name: &str,
    store: &ChromiumStore,
    explicit_user_data_dir: Option<String>,
    kind: ProfileKind,
    matched: Option<&ChromiumProfileMeta>,
) -> DockProfileResolution {
    if kind != ProfileKind::Regular {
        let (pname, badge) = make_special_badge(kind, BrowserEngine::Chromium, exe);
        let pid = if kind == ProfileKind::Guest {
            GUEST_PROFILE_ID
        } else {
            PRIVATE_PROFILE_ID
        };
        let spec = ProfilePinSpec {
            engine: BrowserEngine::Chromium,
            exe: exe.to_string(),
            profile_id: pid.to_string(),
            user_data_dir: explicit_user_data_dir,
            kind,
        };
        let tooltip_label = format_dock_label(browser_name, &pname, true);
        return DockProfileResolution {
            spec,
            browser_name: browser_name.to_string(),
            profile_name: pname,
            show_profile_identity: true,
            badge,
            tooltip_label,
        };
    }

    let meta = matched
        .or_else(|| store.profiles.iter().find(|p| p.is_default))
        .unwrap_or(&store.profiles[0]);
    let show = should_show_profile_identity(store.profiles.len(), meta.is_default, ProfileKind::Regular);
    let spec = ProfilePinSpec {
        engine: BrowserEngine::Chromium,
        exe: exe.to_string(),
        profile_id: meta.dir.clone(),
        user_data_dir: explicit_user_data_dir,
        kind: ProfileKind::Regular,
    };
    let badge = ProfileBadgeSpec {
        kind: ProfileKind::Regular,
        display_name: meta.name.clone(),
        avatar_path: meta.avatar_path.clone(),
        avatar_mtime: meta.avatar_mtime,
        color_rgba: meta.color_rgba,
    };
    let tooltip_label = format_dock_label(browser_name, &meta.name, show);
    DockProfileResolution {
        spec,
        browser_name: browser_name.to_string(),
        profile_name: meta.name.clone(),
        show_profile_identity: show,
        badge,
        tooltip_label,
    }
}

fn build_gecko_resolution(
    exe: &str,
    browser_name: &str,
    profiles: &[GeckoProfileMeta],
    kind: ProfileKind,
    matched: Option<&GeckoProfileMeta>,
    explicit_path: Option<&str>,
    explicit_name: Option<&str>,
) -> DockProfileResolution {
    if kind != ProfileKind::Regular {
        let (pname, badge) = make_special_badge(kind, BrowserEngine::Gecko, exe);
        let spec = ProfilePinSpec {
            engine: BrowserEngine::Gecko,
            exe: exe.to_string(),
            profile_id: PRIVATE_PROFILE_ID.to_string(),
            user_data_dir: None,
            kind,
        };
        let tooltip_label = format_dock_label(browser_name, &pname, true);
        return DockProfileResolution {
            spec,
            browser_name: browser_name.to_string(),
            profile_name: pname,
            show_profile_identity: true,
            badge,
            tooltip_label,
        };
    }

    if let Some(meta) = matched
        .or_else(|| profiles.iter().find(|p| p.is_default))
        .or_else(|| profiles.first())
    {
        let show = should_show_profile_identity(profiles.len(), meta.is_default, ProfileKind::Regular);
        let spec = ProfilePinSpec {
            engine: BrowserEngine::Gecko,
            exe: exe.to_string(),
            profile_id: format!("name:{}", meta.name),
            user_data_dir: None,
            kind: ProfileKind::Regular,
        };
        let badge = ProfileBadgeSpec {
            kind: ProfileKind::Regular,
            display_name: meta.name.clone(),
            avatar_path: None,
            avatar_mtime: 0,
            color_rgba: meta.color_rgba,
        };
        let tooltip_label = format_dock_label(browser_name, &meta.name, show);
        return DockProfileResolution {
            spec,
            browser_name: browser_name.to_string(),
            profile_name: meta.name.clone(),
            show_profile_identity: show,
            badge,
            tooltip_label,
        };
    }

    let (profile_id, profile_name) = if let Some(p) = explicit_path {
        let lbl = Path::new(p)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or(p)
            .to_string();
        (format!("path:{p}"), lbl)
    } else if let Some(n) = explicit_name {
        (format!("name:{n}"), n.to_string())
    } else {
        ("name:default".to_string(), "Default".to_string())
    };
    let spec = ProfilePinSpec {
        engine: BrowserEngine::Gecko,
        exe: exe.to_string(),
        profile_id,
        user_data_dir: None,
        kind: ProfileKind::Regular,
    };
    let badge = ProfileBadgeSpec {
        kind: ProfileKind::Regular,
        display_name: profile_name.clone(),
        avatar_path: None,
        avatar_mtime: 0,
        color_rgba: deterministic_profile_color(&format!("gecko:{profile_name}")),
    };
    let tooltip_label = format_dock_label(browser_name, &profile_name, true);
    DockProfileResolution {
        spec,
        browser_name: browser_name.to_string(),
        profile_name,
        show_profile_identity: true,
        badge,
        tooltip_label,
    }
}

fn hwnd_pid(hwnd: HWND) -> u32 {
    let mut pid = 0u32;
    unsafe {
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
    }
    pid
}

pub fn resolve_running_group_profiles(app: &AppGroup) -> Vec<(AppGroup, Option<DockProfileResolution>)> {
    if app.exe.is_empty() || app.windows.is_empty() {
        return vec![(app.clone(), None)];
    }

    let relaunch_cr = app
        .relaunch_command
        .as_deref()
        .map(parse_chromium_cmdline)
        .unwrap_or_default();

    if let Some(user_data_dir) = find_chromium_user_data_dir(
        &app.exe,
        relaunch_cr.user_data_dir.as_deref(),
        app.relaunch_icon.as_deref(),
    ) {
        if let Some(store) = load_chromium_store_cached(&user_data_dir) {
            return resolve_chromium_group(app, &store, &relaunch_cr);
        }
    }

    if let Some(profiles_ini) = find_gecko_profiles_ini(&app.exe) {
        return resolve_gecko_group(app, &profiles_ini);
    }

    vec![(app.clone(), None)]
}

fn is_chromium_system_profile(
    relaunch_cr: &ChromiumCmdFlags,
    relaunch_icon: Option<&str>,
    aumid: Option<&str>,
) -> bool {
    if relaunch_cr
        .profile_dir
        .as_deref()
        .is_some_and(|d| d.eq_ignore_ascii_case("System Profile"))
    {
        return true;
    }
    if let Some(icon_res) = relaunch_icon {
        if Path::new(strip_icon_resource_index(icon_res))
            .parent()
            .and_then(|p| p.file_name())
            .and_then(|s| s.to_str())
            .is_some_and(|name| name.eq_ignore_ascii_case("System Profile"))
        {
            return true;
        }
    }
    if let Some(a) = aumid {
        let suffix = a.rsplit('.').next().unwrap_or(a);
        if normalize_token(suffix) == "systemprofile" {
            return true;
        }
    }
    false
}

fn resolve_chromium_group(
    app: &AppGroup,
    store: &ChromiumStore,
    relaunch_cr: &ChromiumCmdFlags,
) -> Vec<(AppGroup, Option<DockProfileResolution>)> {
    if is_chromium_system_profile(
        relaunch_cr,
        app.relaunch_icon.as_deref(),
        app.aumid.as_deref(),
    ) {
        return vec![(app.clone(), None)];
    }

    let browser_name = browser_name_for_exe(&app.exe);
    let exe_lower = app.exe.to_ascii_lowercase();
    let explicit_udd = relaunch_cr.user_data_dir.clone();

    // Base resolution shared across the group unless a window's title/cmdline overrides it.
    let base_res = |hwnd: HWND, title: &str| -> DockProfileResolution {
        // 1. Relaunch command flags
        if relaunch_cr.is_guest {
            return build_chromium_resolution(&app.exe, &browser_name, store, explicit_udd.clone(), ProfileKind::Guest, None);
        }
        if relaunch_cr.is_private {
            return build_chromium_resolution(&app.exe, &browser_name, store, explicit_udd.clone(), ProfileKind::Private, None);
        }
        if let Some(kind) = title_chromium_special_kind(title) {
            return build_chromium_resolution(&app.exe, &browser_name, store, explicit_udd.clone(), kind, None);
        }
        if let Some(dir) = relaunch_cr.profile_dir.as_deref() {
            if let Some(m) = store.profiles.iter().find(|p| p.dir.eq_ignore_ascii_case(dir)) {
                return build_chromium_resolution(&app.exe, &browser_name, store, explicit_udd.clone(), ProfileKind::Regular, Some(m));
            }
        }

        // 2. RelaunchIconResource parent directory matching a profile dir
        if let Some(icon_res) = app.relaunch_icon.as_deref() {
            if let Some(parent_name) = Path::new(strip_icon_resource_index(icon_res))
                .parent()
                .and_then(|p| p.file_name())
                .and_then(|s| s.to_str())
            {
                if let Some(m) = store
                    .profiles
                    .iter()
                    .find(|p| p.dir.eq_ignore_ascii_case(parent_name))
                {
                    return build_chromium_resolution(&app.exe, &browser_name, store, explicit_udd.clone(), ProfileKind::Regular, Some(m));
                }
            }
        }

        // 3. AUMID suffix match
        if let Some(aumid) = app.aumid.as_deref() {
            match match_chromium_profile_from_aumid(aumid, &store.profiles) {
                Some(Err(kind)) => {
                    return build_chromium_resolution(&app.exe, &browser_name, store, explicit_udd.clone(), kind, None);
                }
                Some(Ok(m)) => {
                    return build_chromium_resolution(&app.exe, &browser_name, store, explicit_udd.clone(), ProfileKind::Regular, Some(m));
                }
                None => {}
            }
        }

        // 4. RelaunchDisplayNameResource match (skip indirect @dll,-id strings)
        if let Some(rname) = app.relaunch_display_name.as_deref() {
            let rname = rname.trim();
            if !rname.is_empty() && !rname.starts_with('@') {
                if let Some(m) = store
                    .profiles
                    .iter()
                    .find(|p| p.name.eq_ignore_ascii_case(rname))
                {
                    return build_chromium_resolution(&app.exe, &browser_name, store, explicit_udd.clone(), ProfileKind::Regular, Some(m));
                }
            }
        }

        // 5. Process command line fallback
        if let Some(cmd) = query_process_command_line(hwnd_pid(hwnd), &exe_lower) {
            let cmd_flags = parse_chromium_cmdline(&cmd);
            if cmd_flags.is_guest {
                return build_chromium_resolution(&app.exe, &browser_name, store, cmd_flags.user_data_dir.or_else(|| explicit_udd.clone()), ProfileKind::Guest, None);
            }
            if cmd_flags.is_private {
                return build_chromium_resolution(&app.exe, &browser_name, store, cmd_flags.user_data_dir.or_else(|| explicit_udd.clone()), ProfileKind::Private, None);
            }
            if let Some(dir) = cmd_flags.profile_dir.as_deref() {
                if let Some(m) = store.profiles.iter().find(|p| p.dir.eq_ignore_ascii_case(dir)) {
                    return build_chromium_resolution(&app.exe, &browser_name, store, cmd_flags.user_data_dir.or_else(|| explicit_udd.clone()), ProfileKind::Regular, Some(m));
                }
            }
        }

        // 6. Browser default profile
        build_chromium_resolution(&app.exe, &browser_name, store, explicit_udd.clone(), ProfileKind::Regular, None)
    };

    let titles: Vec<String> = app.windows.iter().map(|&w| tracker::window_title(w)).collect();
    let any_special_title = titles.iter().any(|t| title_chromium_special_kind(t).is_some());
    if !any_special_title && app.windows.len() > 1 {
        let res = base_res(app.windows[0], &titles[0]);
        return vec![(app.clone(), Some(res))];
    }

    split_windows_by_resolution(app, &titles, base_res)
}

fn resolve_gecko_group(
    app: &AppGroup,
    profiles_ini: &Path,
) -> Vec<(AppGroup, Option<DockProfileResolution>)> {
    let browser_name = browser_name_for_exe(&app.exe);
    let exe_lower = app.exe.to_ascii_lowercase();
    let install_hash = app.aumid.as_deref().and_then(|a| {
        let h = a.trim();
        (h.len() == 16 && h.chars().all(|c| c.is_ascii_hexdigit())).then_some(h)
    });
    let profiles = load_gecko_profiles_cached(profiles_ini, install_hash);
    let relaunch_gk = app
        .relaunch_command
        .as_deref()
        .map(parse_gecko_cmdline)
        .unwrap_or_default();

    let titles: Vec<String> = app.windows.iter().map(|&w| tracker::window_title(w)).collect();
    split_windows_by_resolution(app, &titles, |hwnd, title| {
        let aumid_private = app
            .aumid
            .as_deref()
            .is_some_and(|a| a.to_ascii_lowercase().contains("privatebrowsing"));
        if relaunch_gk.is_private || aumid_private || title_is_gecko_private(title) {
            return build_gecko_resolution(&app.exe, &browser_name, &profiles, ProfileKind::Private, None, None, None);
        }

        let cmd_gk = query_process_command_line(hwnd_pid(hwnd), &exe_lower)
            .map(|c| parse_gecko_cmdline(&c))
            .unwrap_or_default();
        if cmd_gk.is_private {
            return build_gecko_resolution(&app.exe, &browser_name, &profiles, ProfileKind::Private, None, None, None);
        }

        let p_name = relaunch_gk.profile_name.as_deref().or(cmd_gk.profile_name.as_deref());
        let p_path = relaunch_gk.profile_path.as_deref().or(cmd_gk.profile_path.as_deref());
        let matched = p_path
            .and_then(|pp| {
                let norm = normalize_path(pp);
                profiles
                    .iter()
                    .find(|m| normalize_path(&m.path.to_string_lossy()).eq_ignore_ascii_case(&norm))
            })
            .or_else(|| p_name.and_then(|pn| profiles.iter().find(|m| m.name.eq_ignore_ascii_case(pn))));

        build_gecko_resolution(
            &app.exe,
            &browser_name,
            &profiles,
            ProfileKind::Regular,
            matched,
            p_path,
            p_name,
        )
    })
}

fn split_windows_by_resolution<F>(
    app: &AppGroup,
    titles: &[String],
    mut resolve_one: F,
) -> Vec<(AppGroup, Option<DockProfileResolution>)>
where
    F: FnMut(HWND, &str) -> DockProfileResolution,
{
    let mut buckets: Vec<(AppGroup, DockProfileResolution)> = Vec::new();
    for (&hwnd, title) in app.windows.iter().zip(titles.iter()) {
        let res = resolve_one(hwnd, title);
        if let Some((group, _)) = buckets.iter_mut().find(|(_, r)| r.spec.matches(&res.spec)) {
            group.windows.push(hwnd);
        } else {
            let mut sub = app.clone();
            sub.windows = vec![hwnd];
            buckets.push((sub, res));
        }
    }
    buckets.into_iter().map(|(g, r)| (g, Some(r))).collect()
}

pub fn resolve_pinned_profile(entry: &str) -> Option<DockProfileResolution> {
    let spec = ProfilePinSpec::parse(entry)?;
    let browser_name = browser_name_for_exe(&spec.exe);

    if spec.kind != ProfileKind::Regular {
        let (pname, badge) = make_special_badge(spec.kind, spec.engine, &spec.exe);
        let tooltip_label = format_dock_label(&browser_name, &pname, true);
        return Some(DockProfileResolution {
            spec,
            browser_name,
            profile_name: pname,
            show_profile_identity: true,
            badge,
            tooltip_label,
        });
    }

    match spec.engine {
        BrowserEngine::Chromium => {
            if let Some(user_data_dir) =
                find_chromium_user_data_dir(&spec.exe, spec.user_data_dir.as_deref(), None)
            {
                if let Some(store) = load_chromium_store_cached(&user_data_dir) {
                    if let Some(meta) = store
                        .profiles
                        .iter()
                        .find(|p| p.dir.eq_ignore_ascii_case(&spec.profile_id))
                    {
                        return Some(build_chromium_resolution(
                            &spec.exe,
                            &browser_name,
                            &store,
                            spec.user_data_dir,
                            ProfileKind::Regular,
                            Some(meta),
                        ));
                    }
                }
            }
            let pname = spec.profile_id.clone();
            let badge = ProfileBadgeSpec {
                kind: ProfileKind::Regular,
                display_name: pname.clone(),
                avatar_path: None,
                avatar_mtime: 0,
                color_rgba: deterministic_profile_color(&format!("{}:{pname}", spec.profile_id)),
            };
            let tooltip_label = format_dock_label(&browser_name, &pname, true);
            Some(DockProfileResolution {
                spec,
                browser_name,
                profile_name: pname,
                show_profile_identity: true,
                badge,
                tooltip_label,
            })
        }
        BrowserEngine::Gecko => {
            let want_name = strip_prefix_ignore_ascii_case(&spec.profile_id, "name:");
            let want_path = strip_prefix_ignore_ascii_case(&spec.profile_id, "path:");
            if let Some(profiles_ini) = find_gecko_profiles_ini(&spec.exe) {
                let profiles = load_gecko_profiles_cached(&profiles_ini, None);
                let matched = want_path
                    .and_then(|wp| {
                        let norm = normalize_path(wp);
                        profiles.iter().find(|p| {
                            normalize_path(&p.path.to_string_lossy()).eq_ignore_ascii_case(&norm)
                        })
                    })
                    .or_else(|| {
                        want_name.and_then(|wn| {
                            profiles.iter().find(|p| p.name.eq_ignore_ascii_case(wn))
                        })
                    });
                if let Some(meta) = matched {
                    return Some(build_gecko_resolution(
                        &spec.exe,
                        &browser_name,
                        &profiles,
                        ProfileKind::Regular,
                        Some(meta),
                        want_path,
                        want_name,
                    ));
                }
            }
            let pname = want_name
                .map(str::to_string)
                .or_else(|| {
                    want_path.map(|wp| {
                        Path::new(wp)
                            .file_name()
                            .and_then(|s| s.to_str())
                            .unwrap_or(wp)
                            .to_string()
                    })
                })
                .unwrap_or_else(|| spec.profile_id.clone());
            let badge = ProfileBadgeSpec {
                kind: ProfileKind::Regular,
                display_name: pname.clone(),
                avatar_path: None,
                avatar_mtime: 0,
                color_rgba: deterministic_profile_color(&format!("gecko:{pname}")),
            };
            let tooltip_label = format_dock_label(&browser_name, &pname, true);
            Some(DockProfileResolution {
                spec,
                browser_name,
                profile_name: pname,
                show_profile_identity: true,
                badge,
                tooltip_label,
            })
        }
    }
}

pub fn pinned_profile_label(entry: &str) -> Option<String> {
    let res = resolve_pinned_profile(entry)?;
    Some(res.tooltip_label)
}

pub fn pinned_profile_subtitle(entry: &str) -> Option<String> {
    let spec = ProfilePinSpec::parse(entry)?;
    let engine_label = match spec.engine {
        BrowserEngine::Chromium => "Chromium Profile",
        BrowserEngine::Gecko => "Gecko Profile",
    };
    let name = match spec.kind {
        ProfileKind::Guest => "Guest".to_string(),
        ProfileKind::Private => {
            if exe_stem_lower(&spec.exe) == "msedge" {
                "InPrivate".to_string()
            } else if spec.engine == BrowserEngine::Gecko {
                "Private".to_string()
            } else {
                "Incognito".to_string()
            }
        }
        ProfileKind::Regular => {
            if let Some(n) = strip_prefix_ignore_ascii_case(&spec.profile_id, "name:") {
                n.to_string()
            } else if let Some(p) = strip_prefix_ignore_ascii_case(&spec.profile_id, "path:") {
                Path::new(p)
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or(p)
                    .to_string()
            } else {
                spec.profile_id
            }
        }
    };
    Some(format!("{engine_label} · {name}"))
}

pub fn list_profiles_for_exe(entry: &str) -> Vec<DetectedProfile> {
    let Some(exe) = resolve_browser_exe_for_query(entry) else {
        return Vec::new();
    };
    let browser_name = browser_name_for_exe(&exe);

    let explicit_udd = ProfilePinSpec::parse(entry).and_then(|s| s.user_data_dir);
    if let Some(user_data_dir) = find_chromium_user_data_dir(&exe, explicit_udd.as_deref(), None) {
        if let Some(store) = load_chromium_store_cached(&user_data_dir) {
            return store
                .profiles
                .into_iter()
                .map(|p| DetectedProfile {
                    spec: ProfilePinSpec {
                        engine: BrowserEngine::Chromium,
                        exe: exe.clone(),
                        profile_id: p.dir,
                        user_data_dir: explicit_udd.clone(),
                        kind: ProfileKind::Regular,
                    },
                    browser_name: browser_name.clone(),
                    profile_name: p.name.clone(),
                    is_default: p.is_default,
                    badge: ProfileBadgeSpec {
                        kind: ProfileKind::Regular,
                        display_name: p.name,
                        avatar_path: p.avatar_path,
                        avatar_mtime: p.avatar_mtime,
                        color_rgba: p.color_rgba,
                    },
                })
                .collect();
        }
    }

    if let Some(profiles_ini) = find_gecko_profiles_ini(&exe) {
        let profiles = load_gecko_profiles_cached(&profiles_ini, None);
        return profiles
            .into_iter()
            .map(|p| DetectedProfile {
                spec: ProfilePinSpec {
                    engine: BrowserEngine::Gecko,
                    exe: exe.clone(),
                    profile_id: format!("name:{}", p.name),
                    user_data_dir: None,
                    kind: ProfileKind::Regular,
                },
                browser_name: browser_name.clone(),
                profile_name: p.name.clone(),
                is_default: p.is_default,
                badge: ProfileBadgeSpec {
                    kind: ProfileKind::Regular,
                    display_name: p.name,
                    avatar_path: None,
                    avatar_mtime: 0,
                    color_rgba: p.color_rgba,
                },
            })
            .collect();
    }

    Vec::new()
}

fn initial_char(name: &str) -> String {
    name.chars()
        .find(|c| c.is_alphanumeric())
        .or_else(|| name.chars().find(|c| !c.is_whitespace()))
        .unwrap_or('?')
        .to_uppercase()
        .to_string()
}

fn relative_luminance(rgb: [u8; 4]) -> f32 {
    0.2126 * (rgb[0] as f32 / 255.0)
        + 0.7152 * (rgb[1] as f32 / 255.0)
        + 0.0722 * (rgb[2] as f32 / 255.0)
}

pub fn get_badged_icon_rc(
    base_exe: &str,
    fallback_name: &str,
    custom_base_icon: Option<&str>,
    badge: &ProfileBadgeSpec,
) -> Rc<Pixmap> {
    let ch = initial_char(&badge.display_name);
    let avatar_key = badge
        .avatar_path
        .as_deref()
        .map(|p| format!("{}@{}", p.to_ascii_lowercase(), badge.avatar_mtime))
        .unwrap_or_default();
    let cache_key = format!(
        "{}|{}|{:?}|{}|{:02x}{:02x}{:02x}{:02x}|{ch}",
        base_exe.to_ascii_lowercase(),
        custom_base_icon.unwrap_or("").to_ascii_lowercase(),
        badge.kind,
        avatar_key,
        badge.color_rgba[0],
        badge.color_rgba[1],
        badge.color_rgba[2],
        badge.color_rgba[3],
    );

    if let Some(existing) = BADGED_ICON_CACHE.with(|c| c.borrow().get(&cache_key).cloned()) {
        return existing;
    }

    let base_pm = match custom_base_icon {
        Some(custom) => icons::get_custom_icon_rc(custom, base_exe, fallback_name),
        None => icons::get_icon_rc(base_exe, fallback_name),
    };

    let composed = Rc::new(compose_badged_icon(&base_pm, badge, &ch));
    BADGED_ICON_CACHE.with(|c| {
        let mut map = c.borrow_mut();
        if map.len() >= MAX_BADGED_ICON_CACHE {
            map.clear();
        }
        map.insert(cache_key, Rc::clone(&composed));
    });
    composed
}

fn compose_badged_icon(base: &Pixmap, badge: &ProfileBadgeSpec, ch: &str) -> Pixmap {
    const SIZE: u32 = 128;
    const CX: f32 = 99.0;
    const CY: f32 = 29.0;
    const R: f32 = 25.0;

    let mut canvas = Pixmap::new(SIZE, SIZE).expect("badged icon pixmap");
    let sx = SIZE as f32 / base.width() as f32;
    let sy = SIZE as f32 / base.height() as f32;
    canvas.draw_pixmap(
        0,
        0,
        base.as_ref(),
        &PixmapPaint {
            opacity: 1.0,
            blend_mode: tiny_skia::BlendMode::SourceOver,
            quality: FilterQuality::Bilinear,
        },
        Transform::from_scale(sx, sy),
        None,
    );

    // Outer subtle dark shadow & light separator ring
    if let Some(sh) = circle(CX, CY + 1.5, R + 3.0) {
        fill_path(&mut canvas, &sh, Color::from_rgba8(0, 0, 0, 105));
    }
    if let Some(ring) = circle(CX, CY, R + 2.0) {
        fill_path(&mut canvas, &ring, Color::from_rgba8(255, 255, 255, 240));
    }

    if let Some(avatar_path) = badge.avatar_path.as_deref() {
        if let Some(mut av) = icons::load_avatar_square(avatar_path, (R * 2.0) as u32) {
            mask_circular_alpha(&mut av, R);
            let dx = (CX - R).round() as i32;
            let dy = (CY - R).round() as i32;
            canvas.draw_pixmap(
                dx,
                dy,
                av.as_ref(),
                &PixmapPaint::default(),
                Transform::identity(),
                None,
            );
            return canvas;
        }
    }

    match badge.kind {
        ProfileKind::Guest => {
            if let Some(bg) = circle(CX, CY, R) {
                fill_path(&mut canvas, &bg, Color::from_rgba8(95, 99, 104, 255));
            }
            let white = Color::from_rgba8(255, 255, 255, 245);
            if let Some(head) = circle(CX, CY - 5.5, 6.2) {
                fill_path(&mut canvas, &head, white);
            }
            // Shoulders dome clipped to badge interior
            let mut sh_pm = Pixmap::new((R * 2.0) as u32, (R * 2.0) as u32).expect("guest badge");
            if let Some(body) = circle(R, R + 17.5, 14.5) {
                fill_path(&mut sh_pm, &body, white);
            }
            mask_circular_alpha(&mut sh_pm, R);
            canvas.draw_pixmap(
                (CX - R).round() as i32,
                (CY - R).round() as i32,
                sh_pm.as_ref(),
                &PixmapPaint::default(),
                Transform::identity(),
                None,
            );
        }
        ProfileKind::Private => {
            if let Some(bg) = circle(CX, CY, R) {
                fill_path(&mut canvas, &bg, Color::from_rgba8(43, 45, 56, 255));
            }
            let white = Color::from_rgba8(255, 255, 255, 245);
            // Hat crown
            if let Some(crown) = rounded_rect(CX - 7.5, CY - 12.0, 15.0, 9.5, 2.5) {
                fill_path(&mut canvas, &crown, white);
            }
            // Hat brim
            if let Some(brim) = rounded_rect(CX - 13.0, CY - 3.5, 26.0, 3.0, 1.5) {
                fill_path(&mut canvas, &brim, white);
            }
            // Twin glasses lenses
            if let Some(left) = circle(CX - 5.8, CY + 6.8, 4.6) {
                stroke_path(&mut canvas, &left, white, 2.2);
            }
            if let Some(right) = circle(CX + 5.8, CY + 6.8, 4.6) {
                stroke_path(&mut canvas, &right, white, 2.2);
            }
            if let Some(bridge) = rounded_rect(CX - 1.6, CY + 5.7, 3.2, 2.2, 1.0) {
                fill_path(&mut canvas, &bridge, white);
            }
        }
        ProfileKind::Regular => {
            let [r, g, b, _] = badge.color_rgba;
            if let Some(bg) = circle(CX, CY, R) {
                fill_path(&mut canvas, &bg, Color::from_rgba8(r, g, b, 255));
            }
            let fg = if relative_luminance(badge.color_rgba) > 0.72 {
                Color::from_rgba8(22, 24, 29, 255)
            } else {
                Color::from_rgba8(255, 255, 255, 255)
            };
            let font_px = 26.0;
            let (tw, th) = measure(ch, font_px, FontKind::Bold);
            draw_text(
                &mut canvas,
                ch,
                CX - tw * 0.5,
                CY - th * 0.5,
                font_px,
                FontKind::Bold,
                fg,
            );
        }
    }

    canvas
}

fn mask_circular_alpha(pm: &mut Pixmap, radius: f32) {
    let w = pm.width();
    let h = pm.height();
    let cx = w as f32 * 0.5;
    let cy = h as f32 * 0.5;
    let data = pm.data_mut();
    for y in 0..h {
        let dy = y as f32 + 0.5 - cy;
        for x in 0..w {
            let dx = x as f32 + 0.5 - cx;
            let dist = (dx * dx + dy * dy).sqrt();
            let cov = if dist <= radius - 0.5 {
                1.0
            } else if dist >= radius + 0.5 {
                0.0
            } else {
                radius + 0.5 - dist
            };
            if cov >= 0.999 {
                continue;
            }
            let o = ((y * w + x) * 4) as usize;
            if cov <= 0.001 {
                data[o..o + 4].fill(0);
            } else {
                data[o] = (data[o] as f32 * cov).round() as u8;
                data[o + 1] = (data[o + 1] as f32 * cov).round() as u8;
                data[o + 2] = (data[o + 2] as f32 * cov).round() as u8;
                data[o + 3] = (data[o + 3] as f32 * cov).round() as u8;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("canopy_bp_test_{tag}_{nanos}"));
        let _ = fs::create_dir_all(&dir);
        dir
    }

    #[test]
    fn chromium_local_state_parsing_filters_and_resolves_avatars() {
        let root = temp_dir("cr_state");
        let prof_default = root.join("Default");
        let prof_work = root.join("Profile 1");
        let avatars = root.join("Avatars");
        fs::create_dir_all(&prof_default).unwrap();
        fs::create_dir_all(&prof_work).unwrap();
        fs::create_dir_all(&avatars).unwrap();
        fs::write(prof_default.join("Google Profile Picture.png"), b"png").unwrap();
        fs::write(avatars.join("avatar_work.png"), b"png").unwrap();

        let json = r#"{
            "profile": {
                "last_used": "Profile 1",
                "info_cache": {
                    "Default": {
                        "name": "ChrisZo",
                        "gaia_picture_file_name": "Google Profile Picture.png",
                        "use_gaia_picture": true,
                        "profile_highlight_color": -16089857
                    },
                    "Profile 1": {
                        "name": "test",
                        "gaia_picture_file_name": "Google Profile Picture.png",
                        "use_gaia_picture": false,
                        "downloaded_avatar_file_name": "avatar_work.png",
                        "default_avatar_fill_color": -16711936
                    },
                    "System Profile": { "name": "System" },
                    "Guest Profile": { "name": "Guest" },
                    "Profile 2": { "name": "Hidden", "is_omitted_from_profile_list": true },
                    "Profile 3": { "name": "Temp", "is_ephemeral": true }
                }
            }
        }"#;

        let store = parse_chromium_local_state(json, &root).expect("should parse store");
        assert_eq!(store.profiles.len(), 2);
        assert_eq!(store.last_used.as_deref(), Some("Profile 1"));

        let def = &store.profiles[0];
        assert_eq!(def.dir, "Default");
        assert_eq!(def.name, "ChrisZo");
        assert!(def.is_default);
        assert!(def
            .avatar_path
            .as_deref()
            .unwrap()
            .ends_with("Google Profile Picture.png"));
        assert_eq!(def.color_rgba, [0x0A, 0x7C, 0xFF, 0xFF]);

        let work = &store.profiles[1];
        assert_eq!(work.dir, "Profile 1");
        assert_eq!(work.name, "test");
        assert!(!work.is_default);
        assert!(work
            .avatar_path
            .as_deref()
            .unwrap()
            .ends_with("avatar_work.png"));
        assert_eq!(work.color_rgba, [0x00, 0xFF, 0x00, 0xFF]);

        // Non-browser Electron-like Local State without info_cache returns None.
        assert!(parse_chromium_local_state(r#"{"os_crypt":{}}"#, &root).is_none());
        assert!(parse_chromium_local_state(r#"{"profile":{"info_cache":{}}}"#, &root).is_none());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn chromium_cmdline_and_aumid_parsing() {
        let f = parse_chromium_cmdline(
            r#""C:\Program Files\Helium\Application\helium.exe" --user-data-dir="C:\My Data\Helium" --profile-directory="Profile 1" --new-window"#,
        );
        assert_eq!(f.profile_dir.as_deref(), Some("Profile 1"));
        assert_eq!(f.user_data_dir.as_deref(), Some(r"C:\My Data\Helium"));
        assert!(!f.is_guest);
        assert!(!f.is_private);

        let f2 = parse_chromium_cmdline(r#"chrome.exe --profile-directory "Profile 2" --incognito"#);
        assert_eq!(f2.profile_dir.as_deref(), Some("Profile 2"));
        assert!(f2.is_private);

        let f3 = parse_chromium_cmdline(r#"msedge.exe --guest --inprivate"#);
        assert!(f3.is_guest);
        assert!(f3.is_private);

        let profiles = vec![
            ChromiumProfileMeta {
                dir: "Default".into(),
                name: "Main".into(),
                avatar_path: None,
                avatar_mtime: 0,
                color_rgba: [10, 132, 255, 255],
                is_default: true,
            },
            ChromiumProfileMeta {
                dir: "Profile 1".into(),
                name: "Work".into(),
                avatar_path: None,
                avatar_mtime: 0,
                color_rgba: [52, 199, 89, 255],
                is_default: false,
            },
        ];
        assert!(matches!(
            match_chromium_profile_from_aumid("Helium.UserData.Profile1", &profiles),
            Some(Ok(p)) if p.dir == "Profile 1"
        ));
        assert!(matches!(
            match_chromium_profile_from_aumid("Helium.UserData.Guest", &profiles),
            Some(Err(ProfileKind::Guest))
        ));
        assert!(matches!(
            match_chromium_profile_from_aumid("MSEdge.InPrivate", &profiles),
            Some(Err(ProfileKind::Private))
        ));
    }

    #[test]
    fn gecko_ini_and_cmdline_parsing() {
        let app_ini = "[App]\nVendor=Mozilla\nName=Firefox\nVersion=130.0\n";
        assert_eq!(
            parse_gecko_application_ini(app_ini),
            (Some("Mozilla".into()), Some("Firefox".into()))
        );

        let profiles_ini = "\
[Install308046B0AF4A39CB]
Default=Profiles/abcd.work
Locked=1

[Profile0]
Name=default-release
IsRelative=1
Path=Profiles/1234.default-release
Default=1

[Profile1]
Name=Work
IsRelative=1
Path=Profiles/abcd.work

[Profile2]
Name=Custom
IsRelative=0
Path=D:\\GeckoProfiles\\Custom
";
        let base = Path::new(r"C:\Users\me\AppData\Roaming\Mozilla\Firefox");
        let list = parse_gecko_profiles_ini(profiles_ini, base, Some("308046B0AF4A39CB"));
        assert_eq!(list.len(), 3);
        assert!(!list[0].is_default);
        assert!(list[1].is_default);
        assert_eq!(list[1].name, "Work");
        assert_eq!(list[2].path, PathBuf::from(r"D:\GeckoProfiles\Custom"));

        // Without matching install hash, first install default still wins over Profile0 Default=1.
        let list_no_hash = parse_gecko_profiles_ini(profiles_ini, base, None);
        assert!(list_no_hash[1].is_default);

        let f1 = parse_gecko_cmdline(r#""C:\Program Files\Zen\zen.exe" -P "My Profile" -no-remote"#);
        assert_eq!(f1.profile_name.as_deref(), Some("My Profile"));
        assert!(!f1.is_private);

        let f2 = parse_gecko_cmdline(r#"firefox.exe --profile "D:\My Prof" -private-window"#);
        assert_eq!(f2.profile_path.as_deref(), Some(r"D:\My Prof"));
        assert!(f2.is_private);
    }

    #[test]
    fn label_formatting_and_visibility_rules() {
        // Single default profile stays plain.
        assert!(!should_show_profile_identity(1, true, ProfileKind::Regular));
        assert_eq!(format_dock_label("Helium", "Default", false), "Helium");

        // Multi-profile or non-default shows profile identity.
        assert!(should_show_profile_identity(2, true, ProfileKind::Regular));
        assert!(should_show_profile_identity(1, false, ProfileKind::Regular));
        assert_eq!(
            format_dock_label("Helium", "ChrisZo", true),
            "Helium — ChrisZo"
        );

        // Guest / Private always show identity.
        assert!(should_show_profile_identity(1, true, ProfileKind::Guest));
        assert!(should_show_profile_identity(1, true, ProfileKind::Private));
        assert_eq!(
            format_dock_label("Helium", "Guest", true),
            "Helium — Guest"
        );
    }

    #[test]
    fn merge_rules_isolate_plain_pins_and_distinct_profiles() {
        let exe = r"C:\Apps\Helium\helium.exe";
        let res_p1 = DockProfileResolution {
            spec: ProfilePinSpec {
                engine: BrowserEngine::Chromium,
                exe: exe.into(),
                profile_id: "Default".into(),
                user_data_dir: None,
                kind: ProfileKind::Regular,
            },
            browser_name: "Helium".into(),
            profile_name: "ChrisZo".into(),
            show_profile_identity: true,
            badge: ProfileBadgeSpec {
                kind: ProfileKind::Regular,
                display_name: "ChrisZo".into(),
                avatar_path: None,
                avatar_mtime: 0,
                color_rgba: [10, 132, 255, 255],
            },
            tooltip_label: "Helium — ChrisZo".into(),
        };
        let pin_p1 = res_p1.spec.encode();
        let pin_p2 = ProfilePinSpec {
            engine: BrowserEngine::Chromium,
            exe: exe.into(),
            profile_id: "Profile 1".into(),
            user_data_dir: None,
            kind: ProfileKind::Regular,
        }
        .encode();

        // Exact profile matches merge.
        assert!(matches_pinned_entry(
            &pin_p1,
            &pin_p1.to_ascii_lowercase(),
            Some(&res_p1),
            exe,
            Some("Helium.Default")
        ));
        // Different profile does NOT merge.
        assert!(!matches_pinned_entry(
            &pin_p2,
            &pin_p2.to_ascii_lowercase(),
            Some(&res_p1),
            exe,
            Some("Helium.Default")
        ));
        // Plain browser pin does NOT merge with profiled running browser.
        assert!(!matches_pinned_entry(
            exe,
            &exe.to_ascii_lowercase(),
            Some(&res_p1),
            exe,
            Some("Helium.Default")
        ));

        // Single-profile default browser DOES merge with plain browser pin.
        let mut res_single = res_p1.clone();
        res_single.show_profile_identity = false;
        assert!(matches_pinned_entry(
            exe,
            &exe.to_ascii_lowercase(),
            Some(&res_single),
            exe,
            None
        ));
        // And single-profile Edge merges with shell:AppsFolder\MSEdge.
        assert!(matches_pinned_entry(
            r"shell:AppsFolder\MSEdge",
            r"shell:appsfolder\msedge",
            Some(&res_single),
            r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe",
            Some("MSEdge.UserData.Default")
        ));
    }

    #[test]
    fn launch_command_and_pin_spec_roundtrip() {
        let cr = ProfilePinSpec {
            engine: BrowserEngine::Chromium,
            exe: r"C:\Apps\Helium\helium.exe".into(),
            profile_id: "Profile 1".into(),
            user_data_dir: Some(r"C:\Data\Helium".into()),
            kind: ProfileKind::Regular,
        };
        let encoded = cr.encode();
        assert_eq!(ProfilePinSpec::parse(&encoded), Some(cr.clone()));
        assert_eq!(
            build_launch_command(&cr, true),
            (
                r"C:\Apps\Helium\helium.exe".into(),
                r#"--user-data-dir=C:\Data\Helium --profile-directory="Profile 1" --new-window"#
                    .into()
            )
        );
        let cr_spaced = ProfilePinSpec {
            user_data_dir: Some(r"C:\My Data\Helium".into()),
            ..cr.clone()
        };
        assert_eq!(
            build_launch_command(&cr_spaced, false).1,
            r#"--user-data-dir="C:\My Data\Helium" --profile-directory="Profile 1""#
        );

        let cr_guest = ProfilePinSpec {
            engine: BrowserEngine::Chromium,
            exe: r"C:\Apps\Helium\helium.exe".into(),
            profile_id: GUEST_PROFILE_ID.into(),
            user_data_dir: None,
            kind: ProfileKind::Guest,
        };
        assert_eq!(
            build_launch_command(&cr_guest, false).1,
            "--guest"
        );

        let edge_priv = ProfilePinSpec {
            engine: BrowserEngine::Chromium,
            exe: r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe".into(),
            profile_id: PRIVATE_PROFILE_ID.into(),
            user_data_dir: None,
            kind: ProfileKind::Private,
        };
        assert_eq!(
            build_launch_command(&edge_priv, true).1,
            "--inprivate --new-window"
        );

        let cr_priv = ProfilePinSpec {
            engine: BrowserEngine::Chromium,
            exe: r"C:\Program Files\Google\Chrome\Application\chrome.exe".into(),
            profile_id: PRIVATE_PROFILE_ID.into(),
            user_data_dir: None,
            kind: ProfileKind::Private,
        };
        assert_eq!(
            build_launch_command(&cr_priv, false).1,
            "--incognito"
        );

        let gk_name = ProfilePinSpec {
            engine: BrowserEngine::Gecko,
            exe: r"C:\Program Files\Mozilla Firefox\firefox.exe".into(),
            profile_id: "name:My Work".into(),
            user_data_dir: None,
            kind: ProfileKind::Regular,
        };
        assert_eq!(
            build_launch_command(&gk_name, true).1,
            r#"-P "My Work" -new-window"#
        );

        let gk_path = ProfilePinSpec {
            engine: BrowserEngine::Gecko,
            exe: r"C:\Program Files\Zen\zen.exe".into(),
            profile_id: r"path:D:\Zen\Prof 1".into(),
            user_data_dir: None,
            kind: ProfileKind::Regular,
        };
        assert_eq!(
            build_launch_command(&gk_path, false).1,
            r#"--profile "D:\Zen\Prof 1""#
        );

        let gk_priv = ProfilePinSpec {
            engine: BrowserEngine::Gecko,
            exe: r"C:\Program Files\Zen\zen.exe".into(),
            profile_id: PRIVATE_PROFILE_ID.into(),
            user_data_dir: None,
            kind: ProfileKind::Private,
        };
        assert_eq!(
            build_launch_command(&gk_priv, false).1,
            "-private-window"
        );
    }

    #[test]
    fn badged_icon_renders_without_panicking() {
        let base = icons::make_fallback_icon("H", 128);
        for (kind, name) in [
            (ProfileKind::Regular, "ChrisZo"),
            (ProfileKind::Guest, "Guest"),
            (ProfileKind::Private, "Incognito"),
        ] {
            let badge = ProfileBadgeSpec {
                kind,
                display_name: name.into(),
                avatar_path: None,
                avatar_mtime: 0,
                color_rgba: [10, 132, 255, 255],
            };
            let out = compose_badged_icon(&base, &badge, "C");
            assert_eq!(out.width(), 128);
            assert_eq!(out.height(), 128);
            assert!(out.pixel(99, 29).unwrap().alpha() > 0);
        }
    }

    #[test]
    fn detects_chromium_system_profile_picker() {
        let sys_cmd = parse_chromium_cmdline(r#"chrome.exe --profile-directory="System Profile""#);
        assert!(is_chromium_system_profile(&sys_cmd, None, None));
        assert!(is_chromium_system_profile(
            &ChromiumCmdFlags::default(),
            Some(r"C:\Users\me\AppData\Local\Google\Chrome\User Data\System Profile\Google Profile.ico,0"),
            None,
        ));
        assert!(is_chromium_system_profile(
            &ChromiumCmdFlags::default(),
            None,
            Some("Chrome.SystemProfile"),
        ));

        let def_cmd = parse_chromium_cmdline(r#"chrome.exe --profile-directory="Default""#);
        assert!(!is_chromium_system_profile(
            &def_cmd,
            Some(r"C:\Users\me\AppData\Local\Google\Chrome\User Data\Default\Google Profile.ico,0"),
            Some("Chrome.Default"),
        ));
        assert!(!is_chromium_system_profile(
            &ChromiumCmdFlags::default(),
            None,
            Some("Chrome.Profile1"),
        ));
    }

    #[test]
    fn gecko_profiles_ini_handles_multibyte_utf8_section_headers() {
        let ini = "\
[éééé]
Ignored=1

[Profilé0]
Name=Bad
Path=Profiles/bad

[Inställ123]
Default=Profiles/bad

[Profile0]
Name=Main
IsRelative=1
Path=Profiles/main
Default=1
";
        let base = Path::new(r"C:\Users\me\AppData\Roaming\Mozilla\Firefox");
        let list = parse_gecko_profiles_ini(ini, base, None);
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].name, "Main");
        assert!(list[0].is_default);
    }

    #[test]
    fn pin_spec_guards_pipe_delimiter_and_avatar_rejects_traversal() {
        let spec = ProfilePinSpec {
            engine: BrowserEngine::Gecko,
            exe: r"C:\Apps\Zen\zen.exe".into(),
            profile_id: "name:Work | Personal %7C".into(),
            user_data_dir: Some(r"C:\Data\Zen".into()),
            kind: ProfileKind::Regular,
        };
        let encoded = spec.encode();
        assert_eq!(ProfilePinSpec::parse(&encoded), Some(spec));
        assert!(!is_safe_relative_avatar_name("../secret.png"));
        assert!(!is_safe_relative_avatar_name(r"C:\Windows\System32\a.png"));
        assert!(!is_safe_relative_avatar_name(""));
        assert!(is_safe_relative_avatar_name("Google Profile Picture.png"));
    }
}
