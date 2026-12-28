use crate::config;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;
use std::sync::OnceLock;

static RUNTIME_PATH: OnceLock<PathBuf> = OnceLock::new();

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct RuntimeState {
    pub dirty: bool,
    pub pid: u32,
    pub prev_taskbar_state: u32,
    pub appbar_hwnds: Vec<isize>,
}

pub fn init_path() {
    let _ = RUNTIME_PATH.set(config::app_data_dir().join("runtime.json"));
}

pub fn runtime_path() -> PathBuf {
    RUNTIME_PATH
        .get()
        .cloned()
        .unwrap_or_else(|| config::app_data_dir().join("runtime.json"))
}

pub fn load() -> RuntimeState {
    let path = runtime_path();
    match fs::read_to_string(&path) {
        Ok(s) => serde_json::from_str(&s).unwrap_or_default(),
        Err(_) => RuntimeState::default(),
    }
}

pub fn save(state: &RuntimeState) {
    let path = runtime_path();
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if let Ok(json) = serde_json::to_string_pretty(state) {
        let tmp = path.with_extension(format!("json.{}.tmp", std::process::id()));
        if fs::write(&tmp, json).is_err() || fs::rename(&tmp, &path).is_err() {
            let _ = fs::remove_file(&tmp);
        }
    }
}
