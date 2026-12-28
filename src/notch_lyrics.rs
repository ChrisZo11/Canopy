use crate::msg::WM_APP_NOTCH_UPDATE;
use serde::Deserialize;
use std::collections::VecDeque;
use std::ffi::{c_void, OsStr};
use std::os::windows::ffi::OsStrExt;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::thread;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::Networking::WinHttp::{
    WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest, WinHttpQueryDataAvailable,
    WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse, WinHttpSendRequest,
    WinHttpSetOption, WinHttpSetTimeouts, WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
    WINHTTP_ACCESS_TYPE_DEFAULT_PROXY, WINHTTP_FLAG_SECURE, WINHTTP_OPTION_REDIRECT_POLICY,
    WINHTTP_OPTION_REDIRECT_POLICY_DISALLOW_HTTPS_TO_HTTP, WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_STATUS_CODE,
};
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

const LRU_CAPACITY: usize = 16;
const HTTP_TIMEOUT_MS: i32 = 3_000;
const MAX_RESPONSE_BYTES: usize = 512 * 1024;
const LRCLIB_HOST: &str = "lrclib.net";

#[derive(Debug, Clone, PartialEq)]
pub struct LyricLine {
    pub time_secs: Option<f64>,
    pub text: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LyricsStatus {
    Idle,
    Loading,
    Ready,
    NotFound,
    Error,
}

#[derive(Debug, Clone)]
pub struct LyricsSnapshot {
    pub key: String,
    pub status: LyricsStatus,
    pub synced: bool,
    pub lines: Vec<LyricLine>,
}

impl LyricsSnapshot {
    fn idle(key: String) -> Self {
        Self {
            key,
            status: LyricsStatus::Idle,
            synced: false,
            lines: Vec::new(),
        }
    }
}

struct LyricsState {
    current: LyricsSnapshot,
    gen: u64,
    cache: VecDeque<LyricsSnapshot>,
}

impl Default for LyricsState {
    fn default() -> Self {
        Self {
            current: LyricsSnapshot::idle(String::new()),
            gen: 0,
            cache: VecDeque::new(),
        }
    }
}

static CORE_HWND: AtomicIsize = AtomicIsize::new(0);
static STATE: OnceLock<Mutex<LyricsState>> = OnceLock::new();

fn state_lock() -> &'static Mutex<LyricsState> {
    STATE.get_or_init(|| Mutex::new(LyricsState::default()))
}

fn notify_core() {
    let raw = CORE_HWND.load(Ordering::Acquire);
    if raw != 0 {
        unsafe {
            let _ = PostMessageW(
                HWND(raw as *mut c_void),
                WM_APP_NOTCH_UPDATE,
                WPARAM(0),
                LPARAM(0),
            );
        }
    }
}

fn normalize_key(title: &str, artist: &str) -> String {
    format!(
        "{}\0{}",
        title.trim().to_lowercase(),
        artist.trim().to_lowercase()
    )
}

fn lru_get(cache: &mut VecDeque<LyricsSnapshot>, key: &str) -> Option<LyricsSnapshot> {
    let idx = cache.iter().position(|entry| entry.key == key)?;
    let entry = cache.remove(idx)?;
    let cloned = entry.clone();
    cache.push_back(entry);
    Some(cloned)
}

fn lru_put(cache: &mut VecDeque<LyricsSnapshot>, snap: LyricsSnapshot, capacity: usize) {
    if capacity == 0 {
        return;
    }
    if let Some(idx) = cache.iter().position(|entry| entry.key == snap.key) {
        cache.remove(idx);
    }
    while cache.len() >= capacity {
        cache.pop_front();
    }
    cache.push_back(snap);
}

pub fn init(core_hwnd: HWND) {
    CORE_HWND.store(core_hwnd.0 as isize, Ordering::Release);
}

pub fn request_for_track(title: &str, artist: &str, _duration_secs: f64) {
    let title_t = title.trim();
    let artist_t = artist.trim();
    if title_t.is_empty() {
        let changed = state_lock()
            .lock()
            .map(|mut st| {
                let was_non_idle = st.current.status != LyricsStatus::Idle || !st.current.key.is_empty();
                if was_non_idle {
                    st.gen = st.gen.wrapping_add(1);
                    st.current = LyricsSnapshot::idle(String::new());
                }
                was_non_idle
            })
            .unwrap_or(false);
        if changed {
            notify_core();
        }
        return;
    }

    let req_key = normalize_key(title_t, artist_t);
    let spawn_gen = match state_lock().lock() {
        Ok(mut st) => {
            if st.current.key == req_key && st.current.status != LyricsStatus::Idle {
                return;
            }
            if let Some(cached) = lru_get(&mut st.cache, &req_key) {
                st.gen = st.gen.wrapping_add(1);
                st.current = cached;
                drop(st);
                notify_core();
                return;
            }
            st.gen = st.gen.wrapping_add(1);
            let gen = st.gen;
            st.current = LyricsSnapshot {
                key: req_key.clone(),
                status: LyricsStatus::Loading,
                synced: false,
                lines: Vec::new(),
            };
            Some(gen)
        }
        Err(_) => None,
    };

    let Some(req_gen) = spawn_gen else {
        return;
    };

    let title_owned = title_t.to_string();
    let artist_owned = artist_t.to_string();
    let key_owned = req_key.clone();
    if thread::Builder::new()
        .name("notch-lyrics".into())
        .spawn(move || {
            let fetched = fetch_lyrics(&key_owned, &title_owned, &artist_owned);
            let should_notify = if let Ok(mut st) = state_lock().lock() {
                if matches!(fetched.status, LyricsStatus::Ready | LyricsStatus::NotFound) {
                    lru_put(&mut st.cache, fetched.clone(), LRU_CAPACITY);
                }
                if st.gen == req_gen && st.current.key == key_owned {
                    st.current = fetched;
                    true
                } else {
                    false
                }
            } else {
                false
            };
            if should_notify {
                notify_core();
            }
        })
        .is_err()
    {
        if let Ok(mut st) = state_lock().lock() {
            if st.gen == req_gen && st.current.key == req_key {
                st.current.status = LyricsStatus::Error;
            }
        }
        notify_core();
    }
}

pub fn snapshot() -> LyricsSnapshot {
    state_lock()
        .lock()
        .map(|st| st.current.clone())
        .unwrap_or_else(|_| LyricsSnapshot::idle(String::new()))
}

pub fn active_line_index(snap: &LyricsSnapshot, position_secs: f64) -> Option<usize> {
    if !snap.synced || snap.lines.is_empty() || !position_secs.is_finite() {
        return None;
    }
    snap.lines
        .iter()
        .enumerate()
        .filter_map(|(i, line)| line.time_secs.filter(|&t| t <= position_secs).map(|_| i))
        .last()
}

pub fn parse_lrc(lrc: &str) -> Vec<LyricLine> {
    let mut lines = Vec::new();
    for raw in lrc.lines() {
        let mut rest = raw.trim();
        if rest.is_empty() {
            continue;
        }
        let mut timestamps = Vec::new();
        while rest.starts_with('[') {
            let Some(end_idx) = rest.find(']') else {
                break;
            };
            let tag = &rest[1..end_idx];
            if let Some(secs) = parse_lrc_timestamp(tag) {
                timestamps.push(secs);
                rest = &rest[end_idx + 1..];
            } else if timestamps.is_empty() {
                // Metadata tag such as [ar:...], [ti:...], [offset:...], etc.
                rest = &rest[end_idx + 1..];
            } else {
                break;
            }
        }
        let text = rest.trim();
        if timestamps.is_empty() || text.is_empty() {
            continue;
        }
        for time_secs in timestamps {
            lines.push(LyricLine {
                time_secs: Some(time_secs),
                text: text.to_string(),
            });
        }
    }
    lines.sort_by(|a, b| {
        a.time_secs
            .unwrap_or(0.0)
            .total_cmp(&b.time_secs.unwrap_or(0.0))
    });
    lines
}

fn parse_lrc_timestamp(tag: &str) -> Option<f64> {
    let trimmed = tag.trim();
    let (min_str, sec_part) = trimmed.split_once(':')?;
    if min_str.is_empty() || !min_str.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let minutes = min_str.parse::<u64>().ok()?;
    let (sec_str, frac_secs) = if let Some((s, frac)) = sec_part.split_once('.') {
        if s.is_empty()
            || !s.bytes().all(|b| b.is_ascii_digit())
            || frac.is_empty()
            || !frac.bytes().all(|b| b.is_ascii_digit())
        {
            return None;
        }
        let frac_len = frac.len().min(9);
        let frac_val = frac[..frac_len].parse::<f64>().ok()?;
        let denom = 10_f64.powi(frac_len as i32);
        (s, frac_val / denom)
    } else {
        if sec_part.is_empty() || !sec_part.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        (sec_part, 0.0)
    };
    let seconds = sec_str.parse::<u64>().ok()?;
    if seconds >= 60 {
        return None;
    }
    Some((minutes as f64) * 60.0 + (seconds as f64) + frac_secs)
}

#[derive(Deserialize)]
struct LrcLibResponse {
    #[serde(rename = "syncedLyrics")]
    synced_lyrics: Option<String>,
    #[serde(rename = "plainLyrics")]
    plain_lyrics: Option<String>,
}

fn fetch_lyrics(key: &str, title: &str, artist: &str) -> LyricsSnapshot {
    let path = format!(
        "/api/get?track_name={}&artist_name={}",
        urlencoding::encode(title),
        urlencoding::encode(artist)
    );
    let body = match http_get_lrclib(&path) {
        HttpResult::Ok(bytes) => bytes,
        HttpResult::NotFound => {
            return LyricsSnapshot {
                key: key.to_string(),
                status: LyricsStatus::NotFound,
                synced: false,
                lines: Vec::new(),
            };
        }
        HttpResult::Error => {
            return LyricsSnapshot {
                key: key.to_string(),
                status: LyricsStatus::Error,
                synced: false,
                lines: Vec::new(),
            };
        }
    };

    let Ok(resp) = serde_json::from_slice::<LrcLibResponse>(&body) else {
        return LyricsSnapshot {
            key: key.to_string(),
            status: LyricsStatus::Error,
            synced: false,
            lines: Vec::new(),
        };
    };

    if let Some(ref synced) = resp.synced_lyrics {
        let parsed = parse_lrc(synced);
        if !parsed.is_empty() {
            return LyricsSnapshot {
                key: key.to_string(),
                status: LyricsStatus::Ready,
                synced: true,
                lines: parsed,
            };
        }
    }

    if let Some(ref plain) = resp.plain_lyrics {
        let lines: Vec<LyricLine> = plain
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map(|l| LyricLine {
                time_secs: None,
                text: l.to_string(),
            })
            .collect();
        if !lines.is_empty() {
            return LyricsSnapshot {
                key: key.to_string(),
                status: LyricsStatus::Ready,
                synced: false,
                lines,
            };
        }
    }

    LyricsSnapshot {
        key: key.to_string(),
        status: LyricsStatus::NotFound,
        synced: false,
        lines: Vec::new(),
    }
}

enum HttpResult {
    Ok(Vec<u8>),
    NotFound,
    Error,
}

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

fn http_get_lrclib(path: &str) -> HttpResult {
    let ua = format!("Canopy/{}", env!("CARGO_PKG_VERSION"));
    let ua_w = to_wide_z(&ua);
    let host_w = to_wide_z(LRCLIB_HOST);
    let path_w = to_wide_z(path);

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
            return HttpResult::Error;
        }
        let session = WinHttpHandle(session_ptr);
        let _ = WinHttpSetTimeouts(
            session.0,
            HTTP_TIMEOUT_MS,
            HTTP_TIMEOUT_MS,
            HTTP_TIMEOUT_MS,
            HTTP_TIMEOUT_MS,
        );

        let connect_ptr = WinHttpConnect(session.0, PCWSTR(host_w.as_ptr()), 443, 0);
        if connect_ptr.is_null() {
            return HttpResult::Error;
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
            return HttpResult::Error;
        }
        let req = WinHttpHandle(req_ptr);

        let redirect_policy: u32 = WINHTTP_OPTION_REDIRECT_POLICY_DISALLOW_HTTPS_TO_HTTP;
        let _ = WinHttpSetOption(
            Some(req.0 as *const c_void),
            WINHTTP_OPTION_REDIRECT_POLICY,
            Some(&redirect_policy.to_le_bytes()),
        );

        let headers_w: Vec<u16> = "Accept: application/json\r\n".encode_utf16().collect();
        if WinHttpSendRequest(req.0, Some(&headers_w), None, 0, 0, 0).is_err() {
            return HttpResult::Error;
        }
        if WinHttpReceiveResponse(req.0, std::ptr::null_mut()).is_err() {
            return HttpResult::Error;
        }

        let mut status_code: u32 = 0;
        let mut status_len = std::mem::size_of::<u32>() as u32;
        if WinHttpQueryHeaders(
            req.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some(&mut status_code as *mut u32 as *mut c_void),
            &mut status_len,
            std::ptr::null_mut(),
        )
        .is_err()
        {
            return HttpResult::Error;
        }

        match status_code {
            200 => {}
            404 => return HttpResult::NotFound,
            _ => return HttpResult::Error,
        }

        let mut out = Vec::new();
        let mut buf = [0u8; 8 * 1024];
        loop {
            let mut avail: u32 = 0;
            if WinHttpQueryDataAvailable(req.0, &mut avail).is_err() {
                return HttpResult::Error;
            }
            if avail == 0 {
                break;
            }
            let mut remaining = avail as usize;
            while remaining > 0 {
                let to_read = remaining.min(buf.len()) as u32;
                let mut read_now: u32 = 0;
                if WinHttpReadData(
                    req.0,
                    buf.as_mut_ptr() as *mut c_void,
                    to_read,
                    &mut read_now,
                )
                .is_err()
                {
                    return HttpResult::Error;
                }
                if read_now == 0 {
                    break;
                }
                let n = read_now as usize;
                if out.len().saturating_add(n) > MAX_RESPONSE_BYTES {
                    return HttpResult::Error;
                }
                out.extend_from_slice(&buf[..n]);
                remaining = remaining.saturating_sub(n);
            }
        }
        HttpResult::Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_lrc_handles_timestamps_multi_tags_metadata_and_sorting() {
        let lrc = "\
[ar:Example Artist]\r\n\
[ti:Example Track]\r\n\
[offset:0]\r\n\
[00:15.500]Second line\n\
[00:05.25][01:02.00]Chorus line\n\
[00:10.00]   \n\
[02:00]Closing line\n\
[bad:tag]ignored\n\
plain text without timestamp\n";

        let lines = parse_lrc(lrc);
        assert_eq!(lines.len(), 4);
        assert_eq!(lines[0].text, "Chorus line");
        assert!((lines[0].time_secs.unwrap() - 5.25).abs() < 1e-6);
        assert_eq!(lines[1].text, "Second line");
        assert!((lines[1].time_secs.unwrap() - 15.5).abs() < 1e-6);
        assert_eq!(lines[2].text, "Chorus line");
        assert!((lines[2].time_secs.unwrap() - 62.0).abs() < 1e-6);
        assert_eq!(lines[3].text, "Closing line");
        assert!((lines[3].time_secs.unwrap() - 120.0).abs() < 1e-6);
    }

    #[test]
    fn parse_lrc_skips_invalid_timestamps_and_empty_metadata() {
        assert!(parse_lrc("[ar:Artist]\n[ti:]\n[99:99.00]bad\n[01:60.00]bad").is_empty());
        let parsed = parse_lrc("[00:01.5]Half second");
        assert_eq!(parsed.len(), 1);
        assert!((parsed[0].time_secs.unwrap() - 1.5).abs() < 1e-6);
    }

    #[test]
    fn active_line_index_tracks_position_bounds() {
        let synced = LyricsSnapshot {
            key: "a\0b".to_string(),
            status: LyricsStatus::Ready,
            synced: true,
            lines: vec![
                LyricLine {
                    time_secs: Some(5.0),
                    text: "One".to_string(),
                },
                LyricLine {
                    time_secs: Some(12.5),
                    text: "Two".to_string(),
                },
                LyricLine {
                    time_secs: Some(20.0),
                    text: "Three".to_string(),
                },
            ],
        };
        assert_eq!(active_line_index(&synced, 0.0), None);
        assert_eq!(active_line_index(&synced, 4.99), None);
        assert_eq!(active_line_index(&synced, 5.0), Some(0));
        assert_eq!(active_line_index(&synced, 12.49), Some(0));
        assert_eq!(active_line_index(&synced, 12.5), Some(1));
        assert_eq!(active_line_index(&synced, 99.0), Some(2));
        assert_eq!(active_line_index(&synced, f64::NAN), None);

        let unsynced = LyricsSnapshot {
            synced: false,
            ..synced.clone()
        };
        assert_eq!(active_line_index(&unsynced, 10.0), None);

        let empty = LyricsSnapshot::idle(String::new());
        assert_eq!(active_line_index(&empty, 10.0), None);
    }

    #[test]
    fn lru_cache_evicts_oldest_and_refreshes_on_hit() {
        let mut cache = VecDeque::new();
        for i in 0..16 {
            lru_put(&mut cache, LyricsSnapshot::idle(format!("k{i}")), 16);
        }
        assert_eq!(cache.len(), 16);
        assert!(lru_get(&mut cache, "k0").is_some());
        lru_put(&mut cache, LyricsSnapshot::idle("k16".to_string()), 16);
        assert_eq!(cache.len(), 16);
        assert!(lru_get(&mut cache, "k0").is_some());
        assert!(lru_get(&mut cache, "k1").is_none());
    }
}
