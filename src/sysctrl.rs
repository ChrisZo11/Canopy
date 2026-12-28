use crate::msg::{INJECT_MAGIC, WM_APP_SYSCTRL_UPDATED};
use std::collections::HashMap;
use std::ffi::{c_void, OsStr};
use std::os::windows::ffi::OsStrExt;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::Duration;
use windows::core::{w, BSTR, GUID, HRESULT, IUnknown, Interface, PCSTR, PCWSTR, VARIANT};
use windows::Devices::Bluetooth::{BluetoothCacheMode, BluetoothDevice};
use windows::Devices::Radios::{Radio, RadioKind, RadioState};
use windows::Foundation::{EventRegistrationToken, TypedEventHandler};
use windows::Graphics::Imaging::{
    BitmapAlphaMode, BitmapDecoder, BitmapInterpolationMode, BitmapPixelFormat, BitmapTransform,
    ColorManagementMode, ExifOrientationMode,
};
use windows::Media::Control::{
    GlobalSystemMediaTransportControlsSession, GlobalSystemMediaTransportControlsSessionManager,
    GlobalSystemMediaTransportControlsSessionMediaProperties,
    GlobalSystemMediaTransportControlsSessionPlaybackStatus,
};
use windows::Storage::Streams::IRandomAccessStream;
use windows::Win32::Devices::Bluetooth::{
    BluetoothEnumerateInstalledServices, BluetoothFindDeviceClose, BluetoothFindFirstDevice,
    BluetoothFindFirstRadio, BluetoothFindNextDevice, BluetoothFindNextRadio,
    BluetoothFindRadioClose, BluetoothSetServiceState, BLUETOOTH_DEVICE_INFO,
    BLUETOOTH_DEVICE_SEARCH_PARAMS, BLUETOOTH_FIND_RADIO_PARAMS, BLUETOOTH_SERVICE_ENABLE,
};
use windows::Win32::Devices::DeviceAndDriverInstallation::{
    SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInfo, SetupDiEnumDeviceInterfaces,
    SetupDiGetClassDevsW, SetupDiGetDeviceInstanceIdW, SetupDiGetDeviceInterfaceDetailW,
    SetupDiGetDevicePropertyW, DIGCF_ALLCLASSES, DIGCF_DEVICEINTERFACE, DIGCF_PRESENT,
    SP_DEVICE_INTERFACE_DATA, SP_DEVICE_INTERFACE_DETAIL_DATA_W, SP_DEVINFO_DATA,
};
use windows::Win32::Devices::Display::{
    DestroyPhysicalMonitors, GetMonitorBrightness, GetNumberOfPhysicalMonitorsFromHMONITOR,
    GetPhysicalMonitorsFromHMONITOR, SetMonitorBrightness, PHYSICAL_MONITOR,
};
use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Devices::Properties::{
    DEVPKEY_Device_ContainerId, DEVPKEY_Device_FriendlyName, DEVPROPKEY, DEVPROPTYPE,
    DEVPROP_TYPE_BOOLEAN, DEVPROP_TYPE_BYTE, DEVPROP_TYPE_GUID, DEVPROP_TYPE_STRING,
};
use windows::Win32::Foundation::{
    CloseHandle, ERROR_ACCESS_DENIED, ERROR_INVALID_PARAMETER, HANDLE, HWND, LPARAM, POINT, WPARAM,
};
use windows::Win32::Graphics::Gdi::{MonitorFromPoint, MONITOR_DEFAULTTOPRIMARY};
use windows::Win32::Media::Audio::Endpoints::{IAudioEndpointVolume, IAudioMeterInformation};
use windows::Win32::Media::Audio::{
    eCommunications, eConsole, eMultimedia, eRender, ERole, IDeviceTopology, IMMDevice,
    IMMDeviceEnumerator, IPart, MMDeviceEnumerator, DEVICE_STATE, DEVICE_STATE_ACTIVE,
    DEVICE_STATE_UNPLUGGED,
};
use windows::Win32::Media::KernelStreaming::{
    IKsControl, KSIDENTIFIER, KSIDENTIFIER_0, KSIDENTIFIER_0_0, KSPROPERTY_TYPE_GET,
    KSPROPERTY_TYPE_SET,
};
use windows::Win32::NetworkManagement::WiFi::{
    dot11_BSS_type_any, dot11_BSS_type_independent, dot11_BSS_type_infrastructure,
    wlan_connection_mode_discovery_unsecure, wlan_connection_mode_profile,
    wlan_interface_state_associating, wlan_interface_state_authenticating,
    wlan_interface_state_connected, wlan_interface_state_discovering,
    wlan_interface_state_not_ready, wlan_intf_opcode_current_connection, WlanCloseHandle,
    WlanConnect, WlanDeleteProfile, WlanDisconnect, WlanEnumInterfaces, WlanFreeMemory,
    WlanGetAvailableNetworkList, WlanGetProfileList, WlanOpenHandle, WlanQueryInterface, WlanScan,
    WlanSetProfile, DOT11_AUTH_ALGORITHM, DOT11_AUTH_ALGO_80211_OPEN, DOT11_AUTH_ALGO_OWE,
    DOT11_AUTH_ALGO_RSNA, DOT11_AUTH_ALGO_RSNA_PSK, DOT11_AUTH_ALGO_WPA, DOT11_AUTH_ALGO_WPA3,
    DOT11_AUTH_ALGO_WPA3_ENT, DOT11_AUTH_ALGO_WPA3_SAE, DOT11_AUTH_ALGO_WPA_PSK, DOT11_BSS_TYPE,
    DOT11_CIPHER_ALGORITHM, DOT11_CIPHER_ALGO_CCMP, DOT11_CIPHER_ALGO_CCMP_256,
    DOT11_CIPHER_ALGO_GCMP, DOT11_CIPHER_ALGO_GCMP_256, DOT11_CIPHER_ALGO_TKIP, DOT11_SSID,
    WLAN_AVAILABLE_NETWORK, WLAN_AVAILABLE_NETWORK_CONNECTED, WLAN_AVAILABLE_NETWORK_HAS_PROFILE,
    WLAN_AVAILABLE_NETWORK_INCLUDE_ALL_MANUAL_HIDDEN_PROFILES, WLAN_AVAILABLE_NETWORK_LIST,
    WLAN_CONNECTION_ATTRIBUTES, WLAN_CONNECTION_PARAMETERS, WLAN_INTERFACE_INFO_LIST,
    WLAN_INTERFACE_STATE, WLAN_PROFILE_INFO, WLAN_PROFILE_INFO_LIST, WLAN_PROFILE_USER,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows::Win32::System::Com::StructuredStorage::{PropVariantClear, PropVariantToStringAlloc};
use windows::Win32::System::Com::{
    CoCreateInstance, CoSetProxyBlanket, CLSCTX_ALL, CLSCTX_INPROC_SERVER, EOAC_NONE,
    RPC_C_AUTHN_LEVEL_CALL, RPC_C_IMP_LEVEL_IMPERSONATE, STGM_READ,
};
use windows::Win32::System::IO::DeviceIoControl;
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows::Win32::System::Power::{
    BatteryInformation, BatteryManufactureDate, BatteryTemperature, GetSystemPowerStatus,
    BATTERY_CAPACITY_RELATIVE, BATTERY_CHARGING, BATTERY_CRITICAL, BATTERY_DISCHARGING,
    BATTERY_INFORMATION, BATTERY_MANUFACTURE_DATE, BATTERY_POWER_ON_LINE,
    BATTERY_QUERY_INFORMATION, BATTERY_STATUS, BATTERY_SYSTEM_BATTERY, BATTERY_TAG_INVALID,
    BATTERY_UNKNOWN_CAPACITY, BATTERY_UNKNOWN_RATE, BATTERY_UNKNOWN_VOLTAGE, BATTERY_WAIT_STATUS,
    GUID_DEVICE_BATTERY, IOCTL_BATTERY_QUERY_INFORMATION, IOCTL_BATTERY_QUERY_STATUS,
    IOCTL_BATTERY_QUERY_TAG, SYSTEM_POWER_STATUS,
};
use windows::Win32::System::Registry::{
    RegCloseKey, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW, HKEY, HKEY_CURRENT_USER,
    KEY_READ, KEY_WRITE, REG_DWORD, REG_VALUE_TYPE,
};
use windows::Win32::System::SystemInformation::GetTickCount64;
use windows::Win32::System::WinRT::{RoInitialize, RoUninitialize, RO_INIT_MULTITHREADED};
use windows::Win32::System::Wmi::{
    IWbemClassObject, IWbemLocator, IWbemServices, WbemLocator, WBEM_FLAG_FORWARD_ONLY,
    WBEM_FLAG_RETURN_IMMEDIATELY, WBEM_INFINITE,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, VIRTUAL_KEY,
    VK_MEDIA_NEXT_TRACK, VK_MEDIA_PLAY_PAUSE, VK_MEDIA_PREV_TRACK,
};
use windows::Win32::UI::WindowsAndMessaging::{
    PostMessageW, SendMessageTimeoutW, HWND_BROADCAST, SMTO_ABORTIFHUNG, WM_SETTINGCHANGE,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PowerMode {
    Efficiency,
    Balanced,
    Performance,
}

impl PowerMode {
    pub fn label(self) -> &'static str {
        match self {
            PowerMode::Efficiency => "Efficiency",
            PowerMode::Balanced => "Balanced",
            PowerMode::Performance => "Performance",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaAction {
    Prev,
    PlayPause,
    Next,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WifiAuthKind {
    Wpa3Sae,
    Wpa2Psk,
    WpaPsk,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WifiCipherKind {
    Aes,
    Tkip,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WifiSecurity {
    Open,
    Personal {
        auth: WifiAuthKind,
        cipher: WifiCipherKind,
    },
    Enterprise,
    Unsupported,
}

#[derive(Debug, Clone)]
pub struct WifiNetwork {
    pub ssid: String,
    pub signal: u8,
    pub secured: bool,
    pub connected: bool,
    pub has_profile: bool,
    pub security: WifiSecurity,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioDevice {
    pub id: String,
    pub name: String,
    pub is_default: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BtDeviceKind {
    Speaker,
    Earbuds,
    Mouse,
    Keyboard,
    Phone,
    Generic,
}

#[derive(Debug, Clone)]
pub struct BtDevice {
    pub name: String,
    pub connected: bool,
    pub address: u64,
    pub battery_pct: Option<u8>,
    pub kind: BtDeviceKind,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct BatteryDetails {
    pub available: bool,
    pub capacity_relative: bool,
    pub current_capacity_mwh: Option<u32>,
    pub full_charge_capacity_mwh: Option<u32>,
    pub design_capacity_mwh: Option<u32>,
    pub health_pct: Option<f32>,
    pub charge_pct_precise: Option<f32>,
    pub cycle_count: Option<u32>,
    pub manufacture_date: Option<(u16, u8, u8)>, // (year, month, day)
    pub temperature_c: Option<f32>,
    /// Signed milliwatts: > 0 charging, < 0 discharging, 0 idle
    pub rate_mw: Option<i32>,
    pub voltage_mv: Option<u32>,
    pub power_online: bool,
    pub charging: bool,
    pub discharging: bool,
    pub critical: bool,
}

impl BatteryDetails {
    pub fn status_label(&self) -> &'static str {
        if self.critical {
            "Critical"
        } else if let Some(h) = self.health_pct {
            if h >= 80.0 {
                "Good"
            } else if h >= 60.0 {
                "Fair"
            } else {
                "Poor"
            }
        } else {
            "Good"
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaSessionInfo {
    pub app_id: String,
    pub name: String,
    pub title: String,
    pub artist: String,
    pub playing: bool,
    pub is_current: bool,
}

#[derive(Debug, Clone)]
pub struct MediaArtwork {
    pub width: u32,
    pub height: u32,
    pub rgba: std::sync::Arc<Vec<u8>>, // premultiplied RGBA8, max 128x128
    #[allow(dead_code)]
    pub accent_rgb: [u8; 3],           // dominant vibrant RGB accent
    pub gen: u64,                      // monotonic ID when artwork changes
}

#[derive(Debug, Clone)]
pub struct SystemSnapshot {
    pub wifi_available: bool,
    pub wifi_on: bool,
    pub wifi_ssid: Option<String>,
    pub wifi_signal: u8,
    pub wifi_networks: Vec<WifiNetwork>,
    pub wifi_scanning: bool,
    pub wifi_connecting_ssid: Option<String>,
    pub wifi_error: Option<(String, String)>,
    pub bt_available: bool,
    pub bt_on: bool,
    pub bt_devices: Vec<BtDevice>,
    pub bt_busy_addr: Option<u64>,
    pub bt_busy_connecting: bool,
    pub volume: f32,
    pub muted: bool,
    pub audio_device: String,
    pub audio_devices: Vec<AudioDevice>,
    pub brightness_available: bool,
    pub brightness: u8,
    pub dark_mode: bool,
    pub power_mode: PowerMode,
    pub battery_present: bool,
    pub battery_pct: u8,
    pub battery_charging: bool,
    pub battery_remaining_secs: Option<u32>,
    pub battery_details: BatteryDetails,
    pub media_available: bool,
    pub media_title: String,
    pub media_artist: String,
    pub media_album: String,
    pub media_source: String,
    pub media_source_exe: String,
    pub media_is_fallback: bool,
    pub media_art: Option<MediaArtwork>,
    pub media_position_secs: f64,
    pub media_duration_secs: f64,
    pub media_timeline_updated_ms: u64,
    pub media_playing: bool,
    pub media_sessions: Vec<MediaSessionInfo>,
    pub media_selected_source: Option<String>,
    pub media_shuffle: Option<bool>,
}

impl Default for SystemSnapshot {
    fn default() -> Self {
        Self {
            wifi_available: false,
            wifi_on: false,
            wifi_ssid: None,
            wifi_signal: 0,
            wifi_networks: Vec::new(),
            wifi_scanning: false,
            wifi_connecting_ssid: None,
            wifi_error: None,
            bt_available: false,
            bt_on: false,
            bt_devices: Vec::new(),
            bt_busy_addr: None,
            bt_busy_connecting: false,
            volume: 0.5,
            muted: false,
            audio_device: "Speakers".to_string(),
            audio_devices: Vec::new(),
            brightness_available: false,
            brightness: 100,
            dark_mode: true,
            power_mode: PowerMode::Balanced,
            battery_present: false,
            battery_pct: 100,
            battery_charging: false,
            battery_remaining_secs: None,
            battery_details: BatteryDetails::default(),
            media_available: false,
            media_title: String::new(),
            media_artist: String::new(),
            media_album: String::new(),
            media_source: String::new(),
            media_source_exe: String::new(),
            media_is_fallback: false,
            media_art: None,
            media_position_secs: 0.0,
            media_duration_secs: 0.0,
            media_timeline_updated_ms: 0,
            media_playing: false,
            media_sessions: Vec::new(),
            media_selected_source: None,
            media_shuffle: None,
        }
    }
}

enum Cmd {
    RefreshAll,
    RefreshWifi(bool),
    RefreshBt,
    RefreshAudio,
    RefreshBattery,
    RefreshMedia,
    SetBrightness(u8),
    SetWifiRadio(bool),
    SetBtRadio(bool),
    ConnectWifi(String, u64),
    ConnectWifiWithPassword {
        ssid: String,
        password: String,
        auth: WifiAuthKind,
        cipher: WifiCipherKind,
        gen: u64,
    },
    FinishWifiConnect {
        gen: u64,
        expected_ssid: String,
        temp_profile: bool,
    },
    DisconnectWifi,
    ToggleBtDevice {
        address: u64,
        name: String,
        currently_connected: bool,
        gen: u64,
    },
    FinishBtAction(u64),
    MediaAction(MediaAction),
    MediaSeek(f64),
    MediaToggleShuffle,
    Shutdown,
}

#[derive(Debug, Clone)]
struct MediaPrefs {
    selected_source: Option<String>,
    preferred_player: String,
    include_other_players: bool,
}

static MEDIA_PREFS: Mutex<MediaPrefs> = Mutex::new(MediaPrefs {
    selected_source: None,
    preferred_player: String::new(),
    include_other_players: true,
});

fn read_media_prefs() -> MediaPrefs {
    MEDIA_PREFS
        .lock()
        .map(|g| g.clone())
        .unwrap_or(MediaPrefs {
            selected_source: None,
            preferred_player: String::new(),
            include_other_players: true,
        })
}

static SNAPSHOT: OnceLock<Arc<Mutex<SystemSnapshot>>> = OnceLock::new();
static CMD_TX: Mutex<Option<Sender<Cmd>>> = Mutex::new(None);
static WORKER: Mutex<Option<thread::JoinHandle<()>>> = Mutex::new(None);
static WIFI_CONNECT_GEN: AtomicU64 = AtomicU64::new(0);
static BT_ACTION_GEN: AtomicU64 = AtomicU64::new(0);

fn snap_arc() -> &'static Arc<Mutex<SystemSnapshot>> {
    SNAPSHOT.get_or_init(|| Arc::new(Mutex::new(SystemSnapshot::default())))
}

fn send_cmd(cmd: Cmd) {
    if let Ok(guard) = CMD_TX.lock() {
        if let Some(tx) = guard.as_ref() {
            let _ = tx.send(cmd);
        }
    }
}

pub fn init(core_hwnd: HWND) {
    let (vol, muted, dev) = read_volume();
    let audio_devs = enumerate_audio_devices();
    let dark = read_dark_mode();
    let pmode = read_power_mode();
    let (bat_present, bat_pct, bat_chg, bat_rem) = read_battery();

    if let Ok(mut s) = snap_arc().lock() {
        s.volume = vol;
        s.muted = muted;
        s.audio_device = dev;
        s.audio_devices = audio_devs;
        s.dark_mode = dark;
        s.power_mode = pmode;
        s.battery_present = bat_present;
        s.battery_pct = bat_pct;
        s.battery_charging = bat_chg;
        s.battery_remaining_secs = bat_rem;
    }

    let (tx, rx) = mpsc::channel::<Cmd>();
    if let Ok(mut g) = CMD_TX.lock() {
        *g = Some(tx.clone());
    }

    let core_raw = core_hwnd.0 as isize;
    let handle = thread::Builder::new()
        .name("sysctrl-mta".into())
        .spawn(move || worker_loop(rx, tx, core_raw))
        .ok();

    if let Ok(mut wg) = WORKER.lock() {
        *wg = handle;
    }

    send_cmd(Cmd::RefreshAll);
}

pub fn shutdown() {
    clear_audio_meter();
    send_cmd(Cmd::Shutdown);
    if let Ok(mut g) = CMD_TX.lock() {
        *g = None;
    }
    if let Ok(mut wg) = WORKER.lock() {
        if let Some(h) = wg.take() {
            let _ = h.join();
        }
    }
}

pub fn snapshot() -> SystemSnapshot {
    let mut s = snap_arc()
        .lock()
        .map(|g| g.clone())
        .unwrap_or_default();

    let (vol, muted, dev) = read_volume();
    let dark = read_dark_mode();
    let pmode = read_power_mode();
    let (bat_present, bat_pct, bat_chg, bat_rem) = read_battery();
    s.volume = vol;
    s.muted = muted;
    if !dev.is_empty() {
        s.audio_device = dev;
    }
    s.dark_mode = dark;
    s.power_mode = pmode;
    s.battery_present = bat_present;
    s.battery_pct = bat_pct;
    s.battery_charging = bat_chg;
    s.battery_remaining_secs = bat_rem;
    s
}

pub fn request_refresh_all() {
    send_cmd(Cmd::RefreshAll);
}

pub fn request_wifi_refresh(trigger_scan: bool) {
    if trigger_scan {
        if let Ok(mut s) = snap_arc().lock() {
            s.wifi_scanning = true;
        }
    }
    send_cmd(Cmd::RefreshWifi(trigger_scan));
}

pub fn request_bt_refresh() {
    send_cmd(Cmd::RefreshBt);
}

pub fn request_audio_refresh() {
    send_cmd(Cmd::RefreshAudio);
}

pub fn request_battery_refresh() {
    send_cmd(Cmd::RefreshBattery);
}

pub fn set_brightness(pct: u8) {
    let clamped = pct.min(100);
    if let Ok(mut s) = snap_arc().lock() {
        s.brightness = clamped;
    }
    send_cmd(Cmd::SetBrightness(clamped));
}

pub fn set_wifi_radio(on: bool) {
    if !on {
        WIFI_CONNECT_GEN.fetch_add(1, Ordering::AcqRel);
    }
    if let Ok(mut s) = snap_arc().lock() {
        s.wifi_on = on;
        if !on {
            s.wifi_connecting_ssid = None;
            s.wifi_error = None;
        }
    }
    send_cmd(Cmd::SetWifiRadio(on));
}

pub fn set_bt_radio(on: bool) {
    if !on {
        BT_ACTION_GEN.fetch_add(1, Ordering::AcqRel);
    }
    if let Ok(mut s) = snap_arc().lock() {
        s.bt_on = on;
        if !on {
            s.bt_busy_addr = None;
        }
    }
    send_cmd(Cmd::SetBtRadio(on));
}

pub fn clear_wifi_error() {
    if let Ok(mut s) = snap_arc().lock() {
        s.wifi_error = None;
    }
}

pub fn connect_wifi(ssid: String) {
    let gen = WIFI_CONNECT_GEN.fetch_add(1, Ordering::AcqRel) + 1;
    if let Ok(mut s) = snap_arc().lock() {
        s.wifi_connecting_ssid = Some(ssid.clone());
        s.wifi_error = None;
    }
    send_cmd(Cmd::ConnectWifi(ssid, gen));
}

pub fn connect_wifi_with_password(
    ssid: String,
    password: String,
    auth: WifiAuthKind,
    cipher: WifiCipherKind,
) {
    let gen = WIFI_CONNECT_GEN.fetch_add(1, Ordering::AcqRel) + 1;
    if let Ok(mut s) = snap_arc().lock() {
        s.wifi_connecting_ssid = Some(ssid.clone());
        s.wifi_error = None;
    }
    send_cmd(Cmd::ConnectWifiWithPassword {
        ssid,
        password,
        auth,
        cipher,
        gen,
    });
}

pub fn disconnect_wifi() {
    WIFI_CONNECT_GEN.fetch_add(1, Ordering::AcqRel);
    if let Ok(mut s) = snap_arc().lock() {
        s.wifi_connecting_ssid = None;
        s.wifi_error = None;
    }
    send_cmd(Cmd::DisconnectWifi);
}

pub fn toggle_bt_device(address: u64, name: String, currently_connected: bool) {
    let gen = BT_ACTION_GEN.fetch_add(1, Ordering::AcqRel) + 1;
    if let Ok(mut s) = snap_arc().lock() {
        s.bt_busy_addr = Some(address);
        s.bt_busy_connecting = !currently_connected;
    }
    send_cmd(Cmd::ToggleBtDevice {
        address,
        name,
        currently_connected,
        gen,
    });
}

pub fn media_action(action: MediaAction) {
    send_cmd(Cmd::MediaAction(action));
}

pub fn request_media_refresh() {
    send_cmd(Cmd::RefreshMedia);
}

pub fn media_seek(position_secs: f64) {
    send_cmd(Cmd::MediaSeek(position_secs));
}

pub fn set_media_source(app_id: Option<String>) {
    let normalized = app_id.and_then(|s| {
        let t = s.trim();
        if t.is_empty() {
            None
        } else {
            Some(t.to_string())
        }
    });
    if let Ok(mut prefs) = MEDIA_PREFS.lock() {
        prefs.selected_source = normalized.clone();
    }
    if let Ok(mut s) = snap_arc().lock() {
        s.media_selected_source = normalized;
    }
    send_cmd(Cmd::RefreshMedia);
}

pub fn set_media_preferences(preferred_player: String, include_other_players: bool) {
    let pref = preferred_player.trim().to_string();
    if let Ok(mut prefs) = MEDIA_PREFS.lock() {
        prefs.preferred_player = pref;
        prefs.include_other_players = include_other_players;
    }
    send_cmd(Cmd::RefreshMedia);
}

pub fn media_toggle_shuffle() {
    send_cmd(Cmd::MediaToggleShuffle);
}

fn clear_audio_meter() {
    AUDIO_METER.with(|cell| {
        *cell.borrow_mut() = None;
    });
}

thread_local! {
    static AUDIO_METER: std::cell::RefCell<Option<IAudioMeterInformation>> =
        std::cell::RefCell::new(None);
}

fn acquire_audio_meter() -> Option<IAudioMeterInformation> {
    unsafe {
        let enumerator: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()?;
        let device = enumerator.GetDefaultAudioEndpoint(eRender, eConsole).ok()?;
        device.Activate::<IAudioMeterInformation>(CLSCTX_ALL, None).ok()
    }
}

fn sample_audio_meter(meter: &IAudioMeterInformation) -> Option<(f32, [f32; 2])> {
    unsafe {
        let master = meter.GetPeakValue().ok()?.clamp(0.0, 1.0);
        let count = meter.GetMeteringChannelCount().unwrap_or(0) as usize;
        let lr = if count == 0 {
            [master, master]
        } else if count <= 8 {
            let mut buf = [0.0f32; 8];
            if meter.GetChannelsPeakValues(&mut buf[..count]).is_ok() {
                let l = buf[0].clamp(0.0, 1.0);
                let r = if count >= 2 { buf[1].clamp(0.0, 1.0) } else { l };
                [l, r]
            } else {
                [master, master]
            }
        } else {
            let mut buf = vec![0.0f32; count];
            if meter.GetChannelsPeakValues(&mut buf).is_ok() {
                [buf[0].clamp(0.0, 1.0), buf[1].clamp(0.0, 1.0)]
            } else {
                [master, master]
            }
        };
        Some((master, lr))
    }
}

pub fn read_audio_peak() -> (f32, [f32; 2]) {
    AUDIO_METER.with(|cell| {
        let mut slot = cell.borrow_mut();
        if let Some(meter) = slot.as_ref() {
            if let Some(val) = sample_audio_meter(meter) {
                return val;
            }
            *slot = None;
        }
        if let Some(meter) = acquire_audio_meter() {
            if let Some(val) = sample_audio_meter(&meter) {
                *slot = Some(meter);
                return val;
            }
        }
        (0.0, [0.0, 0.0])
    })
}

// ============================================================================
// Instant Main-Thread Controls
// ============================================================================

// Undocumented Windows COM interface used by mmsys.cpl / System Settings to switch default audio endpoints.
// Vtable order matches Windows 7/10/11 AudioSes.dll: Release is slot 2, SetDefaultEndpoint is slot 13.
const CLSID_POLICY_CONFIG_CLIENT: GUID = GUID::from_u128(0x870af99c_171d_4f9e_af0d_e63df40c2bc9);
const IID_IPOLICY_CONFIG: GUID = GUID::from_u128(0xf8679f50_850a_41cf_9c72_430f290290c8);

unsafe fn read_mmdevice_id(device: &IMMDevice) -> Option<String> {
    let pwstr = device.GetId().ok()?;
    if pwstr.is_null() {
        return None;
    }
    let out = pwstr.to_string().ok();
    windows::Win32::System::Com::CoTaskMemFree(Some(pwstr.0 as *const c_void));
    out
}

unsafe fn read_mmdevice_name(device: &IMMDevice) -> String {
    let mut name = String::new();
    if let Ok(store) = device.OpenPropertyStore(STGM_READ) {
        if let Ok(mut pv) = store.GetValue(&PKEY_Device_FriendlyName) {
            if let Ok(pwstr) = PropVariantToStringAlloc(&pv) {
                if !pwstr.is_null() {
                    if let Ok(s) = pwstr.to_string() {
                        name = s;
                    }
                    windows::Win32::System::Com::CoTaskMemFree(Some(pwstr.0 as *const c_void));
                }
            }
            let _ = PropVariantClear(&mut pv);
        }
    }
    name
}

fn enumerate_audio_devices() -> Vec<AudioDevice> {
    unsafe {
        let Ok(enumerator): Result<IMMDeviceEnumerator, _> =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
        else {
            return Vec::new();
        };
        let default_id = enumerator
            .GetDefaultAudioEndpoint(eRender, eConsole)
            .ok()
            .and_then(|d| read_mmdevice_id(&d));
        let Ok(collection) = enumerator.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE) else {
            return Vec::new();
        };
        let count = collection.GetCount().unwrap_or(0);
        let mut devices = Vec::with_capacity(count as usize);
        for i in 0..count {
            let Ok(dev) = collection.Item(i) else {
                continue;
            };
            let Some(id) = read_mmdevice_id(&dev) else {
                continue;
            };
            let raw_name = read_mmdevice_name(&dev);
            let name = if raw_name.is_empty() {
                "Audio Output".to_string()
            } else {
                raw_name
            };
            let is_default = default_id.as_deref() == Some(id.as_str());
            devices.push(AudioDevice {
                id,
                name,
                is_default,
            });
        }
        // Sort stably by name so rows do not jump under the cursor when switching defaults.
        devices.sort_by(|a, b| {
            a.name
                .to_ascii_lowercase()
                .cmp(&b.name.to_ascii_lowercase())
                .then_with(|| a.id.cmp(&b.id))
        });
        devices
    }
}

fn refresh_audio_devices() {
    let devs = enumerate_audio_devices();
    let (vol, muted, dev) = read_volume();
    if let Ok(mut s) = snap_arc().lock() {
        s.audio_devices = devs;
        s.volume = vol;
        s.muted = muted;
        if !dev.is_empty() {
            s.audio_device = dev;
        }
    }
}

pub fn set_default_audio_device(device_id: &str) -> bool {
    if device_id.is_empty() {
        return false;
    }
    let id_w: Vec<u16> = OsStr::new(device_id).encode_wide().chain(Some(0)).collect();
    let ok = unsafe {
        let Ok(unk): Result<IUnknown, _> =
            CoCreateInstance(&CLSID_POLICY_CONFIG_CLIENT, None, CLSCTX_ALL)
        else {
            log::warn!("CoCreateInstance(CPolicyConfigClient) failed");
            return false;
        };
        let mut raw: *mut c_void = std::ptr::null_mut();
        if unk.query(&IID_IPOLICY_CONFIG, &mut raw).is_err() || raw.is_null() {
            log::warn!("QueryInterface(IPolicyConfig) failed");
            return false;
        }
        let vtbl = *(raw as *const *const usize);
        let release: unsafe extern "system" fn(*mut c_void) -> u32 =
            std::mem::transmute(*vtbl.add(2));
        let set_default: unsafe extern "system" fn(*mut c_void, PCWSTR, ERole) -> HRESULT =
            std::mem::transmute(*vtbl.add(13));
        let mut any_ok = false;
        for role in [eConsole, eMultimedia, eCommunications] {
            if set_default(raw, PCWSTR(id_w.as_ptr()), role).is_ok() {
                any_ok = true;
            }
        }
        let _ = release(raw);
        any_ok
    };
    if ok {
        clear_audio_meter();
        refresh_audio_devices();
    } else {
        log::warn!("SetDefaultEndpoint failed for '{device_id}'");
    }
    ok
}

fn endpoint_volume_and_name() -> Option<(IAudioEndpointVolume, String)> {
    unsafe {
        let enumerator: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()?;
        let device = enumerator.GetDefaultAudioEndpoint(eRender, eConsole).ok()?;
        let ep: IAudioEndpointVolume = device.Activate(CLSCTX_ALL, None).ok()?;
        let name = read_mmdevice_name(&device);
        Some((ep, name))
    }
}

pub fn read_volume() -> (f32, bool, String) {
    let Some((ep, name)) = endpoint_volume_and_name() else {
        return (0.5, false, "Speakers".to_string());
    };
    unsafe {
        let vol = ep.GetMasterVolumeLevelScalar().unwrap_or(0.5).clamp(0.0, 1.0);
        let muted = ep.GetMute().map(|b| b.as_bool()).unwrap_or(false);
        let dev = if name.is_empty() {
            "Speakers".to_string()
        } else {
            name
        };
        (vol, muted, dev)
    }
}

pub fn set_volume(level: f32) {
    let clamped = level.clamp(0.0, 1.0);
    if let Some((ep, _)) = endpoint_volume_and_name() {
        unsafe {
            let _ = ep.SetMasterVolumeLevelScalar(clamped, std::ptr::null());
            if clamped > 0.0 {
                let _ = ep.SetMute(false, std::ptr::null());
            }
        }
    }
    if let Ok(mut s) = snap_arc().lock() {
        s.volume = clamped;
        if clamped > 0.0 {
            s.muted = false;
        }
    }
}

pub fn set_muted(muted: bool) {
    if let Some((ep, _)) = endpoint_volume_and_name() {
        unsafe {
            let _ = ep.SetMute(muted, std::ptr::null());
        }
    }
    if let Ok(mut s) = snap_arc().lock() {
        s.muted = muted;
    }
}

pub fn toggle_mute() {
    let (_, cur_muted, _) = read_volume();
    set_muted(!cur_muted);
}

pub fn step_volume(delta: f32) {
    let (cur, _, _) = read_volume();
    set_volume((cur + delta).clamp(0.0, 1.0));
}

pub fn read_dark_mode() -> bool {
    unsafe {
        let mut hkey = HKEY::default();
        let subkey = w!(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize");
        if RegOpenKeyExW(HKEY_CURRENT_USER, subkey, 0, KEY_READ, &mut hkey).is_err() {
            return true;
        }
        let mut val: u32 = 0;
        let mut size = std::mem::size_of::<u32>() as u32;
        let mut typ = REG_VALUE_TYPE::default();
        let res = RegQueryValueExW(
            hkey,
            w!("SystemUsesLightTheme"),
            None,
            Some(&mut typ),
            Some(&mut val as *mut u32 as *mut u8),
            Some(&mut size),
        );
        let _ = RegCloseKey(hkey);
        if res.is_ok() && typ == REG_DWORD {
            val == 0
        } else {
            true
        }
    }
}

pub fn toggle_dark_mode() -> bool {
    let now_dark = !read_dark_mode();
    let light_val: u32 = if now_dark { 0 } else { 1 };
    unsafe {
        let mut hkey = HKEY::default();
        let subkey = w!(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize");
        if RegOpenKeyExW(HKEY_CURRENT_USER, subkey, 0, KEY_WRITE, &mut hkey).is_ok() {
            let bytes = light_val.to_le_bytes();
            let _ = RegSetValueExW(hkey, w!("AppsUseLightTheme"), 0, REG_DWORD, Some(&bytes));
            let _ = RegSetValueExW(hkey, w!("SystemUsesLightTheme"), 0, REG_DWORD, Some(&bytes));
            let _ = RegCloseKey(hkey);
        }
        let msg_str = w!("ImmersiveColorSet");
        let _ = SendMessageTimeoutW(
            HWND_BROADCAST,
            WM_SETTINGCHANGE,
            WPARAM(0),
            LPARAM(msg_str.as_ptr() as isize),
            SMTO_ABORTIFHUNG,
            500,
            None,
        );
    }
    if let Ok(mut s) = snap_arc().lock() {
        s.dark_mode = now_dark;
    }
    now_dark
}

const GUID_EFFICIENCY: GUID = GUID::from_u128(0x961cc777_2547_4f9d_8174_7d86181b8a7a);
const GUID_BALANCED_ZERO: GUID = GUID::from_u128(0x00000000_0000_0000_0000_000000000000);
const GUID_BALANCED_STD: GUID = GUID::from_u128(0x381b4222_f694_41f0_9685_ff5bb260df2e);
const GUID_PERFORMANCE: GUID = GUID::from_u128(0xded574b5_45a0_4f42_8737_46345c09c238);

type FnPowerGetEffectiveOverlayScheme = unsafe extern "system" fn(*mut GUID) -> u32;
type FnPowerSetActiveOverlayScheme = unsafe extern "system" fn(*const GUID) -> u32;

struct PowerOverlayFns {
    get: Option<FnPowerGetEffectiveOverlayScheme>,
    set: Option<FnPowerSetActiveOverlayScheme>,
}

static POWER_FNS: OnceLock<PowerOverlayFns> = OnceLock::new();

fn power_fns() -> &'static PowerOverlayFns {
    POWER_FNS.get_or_init(|| unsafe {
        let Ok(hmod) = LoadLibraryW(w!("powrprof.dll")) else {
            return PowerOverlayFns { get: None, set: None };
        };
        let get = GetProcAddress(
            hmod,
            PCSTR(b"PowerGetEffectiveOverlayScheme\0".as_ptr()),
        )
        .map(|p| std::mem::transmute::<_, FnPowerGetEffectiveOverlayScheme>(p));
        let set = GetProcAddress(
            hmod,
            PCSTR(b"PowerSetActiveOverlayScheme\0".as_ptr()),
        )
        .map(|p| std::mem::transmute::<_, FnPowerSetActiveOverlayScheme>(p));
        PowerOverlayFns { get, set }
    })
}

pub fn read_power_mode() -> PowerMode {
    let Some(get_fn) = power_fns().get else {
        return PowerMode::Balanced;
    };
    let mut guid = GUID::zeroed();
    let status = unsafe { get_fn(&mut guid) };
    if status != 0 {
        return PowerMode::Balanced;
    }
    if guid == GUID_EFFICIENCY {
        PowerMode::Efficiency
    } else if guid == GUID_PERFORMANCE {
        PowerMode::Performance
    } else if guid == GUID_BALANCED_ZERO || guid == GUID_BALANCED_STD {
        PowerMode::Balanced
    } else {
        PowerMode::Balanced
    }
}

pub fn set_power_mode(mode: PowerMode) {
    if let Some(set_fn) = power_fns().set {
        let guid = match mode {
            PowerMode::Efficiency => GUID_EFFICIENCY,
            PowerMode::Balanced => GUID_BALANCED_ZERO,
            PowerMode::Performance => GUID_PERFORMANCE,
        };
        unsafe {
            let _ = set_fn(&guid);
        }
    }
    if let Ok(mut s) = snap_arc().lock() {
        s.power_mode = mode;
    }
}

pub fn cycle_power_mode() -> PowerMode {
    let next = match read_power_mode() {
        PowerMode::Efficiency => PowerMode::Balanced,
        PowerMode::Balanced => PowerMode::Performance,
        PowerMode::Performance => PowerMode::Efficiency,
    };
    set_power_mode(next);
    next
}

pub fn read_battery() -> (bool, u8, bool, Option<u32>) {
    let mut sps = SYSTEM_POWER_STATUS::default();
    unsafe {
        if GetSystemPowerStatus(&mut sps).is_err() {
            return (false, 100, false, None);
        }
    }
    if (sps.BatteryFlag & 128) != 0 || sps.BatteryLifePercent == 255 {
        return (false, 100, false, None);
    }
    let rem = if sps.BatteryLifeTime != u32::MAX {
        Some(sps.BatteryLifeTime)
    } else {
        None
    };
    (
        true,
        sps.BatteryLifePercent.min(100),
        sps.ACLineStatus == 1,
        rem,
    )
}

fn parse_temperature_dk(raw_dk: u32) -> Option<f32> {
    // Valid ACPI thermal range in tenths of Kelvin: -30.0 C (2432 dK) to +110.0 C (3832 dK)
    if !(2432..=3832).contains(&raw_dk) {
        return None;
    }
    Some((raw_dk as f32 / 10.0) - 273.15)
}

fn parse_manufacture_date(d: BATTERY_MANUFACTURE_DATE) -> Option<(u16, u8, u8)> {
    if (1995..=2100).contains(&d.Year) && (1..=12).contains(&d.Month) && (1..=31).contains(&d.Day)
    {
        Some((d.Year, d.Month, d.Day))
    } else {
        None
    }
}

fn normalize_rate_mw(raw_rate: i32, power_state: u32) -> Option<i32> {
    if raw_rate == BATTERY_UNKNOWN_RATE as i32 || raw_rate.saturating_abs() > 500_000 {
        return None;
    }
    let charging = (power_state & BATTERY_CHARGING) != 0;
    let discharging = (power_state & BATTERY_DISCHARGING) != 0;
    if discharging && !charging && raw_rate > 0 {
        Some(-raw_rate)
    } else if charging && !discharging && raw_rate < 0 {
        Some(-raw_rate)
    } else {
        Some(raw_rate)
    }
}

fn compute_health_pct(full: Option<u32>, design: Option<u32>) -> Option<f32> {
    let (Some(f), Some(d)) = (full, design) else {
        return None;
    };
    if f == 0 || d == 0 {
        return None;
    }
    let pct = (f as f32 / d as f32) * 100.0;
    if pct > 150.0 {
        None
    } else {
        Some(pct)
    }
}

fn compute_charge_pct(current: Option<u32>, full: Option<u32>) -> Option<f32> {
    let (Some(c), Some(f)) = (current, full) else {
        return None;
    };
    if f == 0 {
        return None;
    }
    let pct = (c as f32 / f as f32) * 100.0;
    if pct > 115.0 {
        None
    } else {
        Some(pct.clamp(0.0, 100.0))
    }
}

fn query_single_battery(h: HANDLE) -> Option<(BATTERY_INFORMATION, Option<BATTERY_STATUS>, Option<f32>, Option<(u16, u8, u8)>)> {
    unsafe {
        let wait_timeout: u32 = 0;
        let mut tag: u32 = BATTERY_TAG_INVALID;
        let mut bytes: u32 = 0;
        if DeviceIoControl(
            h,
            IOCTL_BATTERY_QUERY_TAG,
            Some(&wait_timeout as *const u32 as *const c_void),
            std::mem::size_of::<u32>() as u32,
            Some(&mut tag as *mut u32 as *mut c_void),
            std::mem::size_of::<u32>() as u32,
            Some(&mut bytes),
            None,
        )
        .is_err()
            || tag == BATTERY_TAG_INVALID
        {
            return None;
        }

        let bqi = BATTERY_QUERY_INFORMATION {
            BatteryTag: tag,
            InformationLevel: BatteryInformation,
            AtRate: 0,
        };
        let mut info = BATTERY_INFORMATION::default();
        if DeviceIoControl(
            h,
            IOCTL_BATTERY_QUERY_INFORMATION,
            Some(&bqi as *const BATTERY_QUERY_INFORMATION as *const c_void),
            std::mem::size_of::<BATTERY_QUERY_INFORMATION>() as u32,
            Some(&mut info as *mut BATTERY_INFORMATION as *mut c_void),
            std::mem::size_of::<BATTERY_INFORMATION>() as u32,
            Some(&mut bytes),
            None,
        )
        .is_err()
        {
            return None;
        }
        if (info.Capabilities & BATTERY_SYSTEM_BATTERY) == 0 {
            return None;
        }

        let bws = BATTERY_WAIT_STATUS {
            BatteryTag: tag,
            ..Default::default()
        };
        let mut status = BATTERY_STATUS::default();
        let status_opt = if DeviceIoControl(
            h,
            IOCTL_BATTERY_QUERY_STATUS,
            Some(&bws as *const BATTERY_WAIT_STATUS as *const c_void),
            std::mem::size_of::<BATTERY_WAIT_STATUS>() as u32,
            Some(&mut status as *mut BATTERY_STATUS as *mut c_void),
            std::mem::size_of::<BATTERY_STATUS>() as u32,
            Some(&mut bytes),
            None,
        )
        .is_ok()
        {
            Some(status)
        } else {
            None
        };

        let temp_qi = BATTERY_QUERY_INFORMATION {
            BatteryTag: tag,
            InformationLevel: BatteryTemperature,
            AtRate: 0,
        };
        let mut raw_temp: u32 = 0;
        let temp_c = if DeviceIoControl(
            h,
            IOCTL_BATTERY_QUERY_INFORMATION,
            Some(&temp_qi as *const BATTERY_QUERY_INFORMATION as *const c_void),
            std::mem::size_of::<BATTERY_QUERY_INFORMATION>() as u32,
            Some(&mut raw_temp as *mut u32 as *mut c_void),
            std::mem::size_of::<u32>() as u32,
            Some(&mut bytes),
            None,
        )
        .is_ok()
        {
            parse_temperature_dk(raw_temp)
        } else {
            None
        };

        let mfg_qi = BATTERY_QUERY_INFORMATION {
            BatteryTag: tag,
            InformationLevel: BatteryManufactureDate,
            AtRate: 0,
        };
        let mut raw_mfg = BATTERY_MANUFACTURE_DATE::default();
        let mfg_date = if DeviceIoControl(
            h,
            IOCTL_BATTERY_QUERY_INFORMATION,
            Some(&mfg_qi as *const BATTERY_QUERY_INFORMATION as *const c_void),
            std::mem::size_of::<BATTERY_QUERY_INFORMATION>() as u32,
            Some(&mut raw_mfg as *mut BATTERY_MANUFACTURE_DATE as *mut c_void),
            std::mem::size_of::<BATTERY_MANUFACTURE_DATE>() as u32,
            Some(&mut bytes),
            None,
        )
        .is_ok()
        {
            parse_manufacture_date(raw_mfg)
        } else {
            None
        };

        Some((info, status_opt, temp_c, mfg_date))
    }
}

pub fn read_battery_details() -> BatteryDetails {
    let mut details = BatteryDetails::default();
    let hdev = unsafe {
        match SetupDiGetClassDevsW(
            Some(&GUID_DEVICE_BATTERY),
            None,
            None,
            DIGCF_PRESENT | DIGCF_DEVICEINTERFACE,
        ) {
            Ok(h) => h,
            Err(_) => return details,
        }
    };

    let mut design_sum: u64 = 0;
    let mut full_sum: u64 = 0;
    let mut current_sum: u64 = 0;
    let mut has_design = false;
    let mut has_full = false;
    let mut has_current = false;
    let mut rate_sum: i64 = 0;
    let mut has_rate = false;
    let mut max_cycles: Option<u32> = None;

    for idx in 0..16u32 {
        let mut did = SP_DEVICE_INTERFACE_DATA {
            cbSize: std::mem::size_of::<SP_DEVICE_INTERFACE_DATA>() as u32,
            ..Default::default()
        };
        let enum_ok = unsafe {
            SetupDiEnumDeviceInterfaces(hdev, None, &GUID_DEVICE_BATTERY, idx, &mut did).is_ok()
        };
        if !enum_ok {
            break;
        }

        let mut req_size: u32 = 0;
        unsafe {
            let _ = SetupDiGetDeviceInterfaceDetailW(
                hdev,
                &did,
                None,
                0,
                Some(&mut req_size),
                None,
            );
        }
        let min_size = std::mem::size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>() as u32;
        if req_size < min_size {
            continue;
        }

        let word_len = (req_size as usize + 3) / 4;
        let mut buf = vec![0u32; word_len];
        let detail_ptr = buf.as_mut_ptr() as *mut SP_DEVICE_INTERFACE_DETAIL_DATA_W;
        unsafe {
            (*detail_ptr).cbSize = min_size;
            if SetupDiGetDeviceInterfaceDetailW(
                hdev,
                &did,
                Some(detail_ptr),
                req_size,
                None,
                None,
            )
            .is_err()
            {
                continue;
            }
        }

        let path_ptr = unsafe { std::ptr::addr_of!((*detail_ptr).DevicePath) as *const u16 };
        let h = unsafe {
            CreateFileW(
                PCWSTR(path_ptr),
                0x8000_0000 | 0x4000_0000,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                None,
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                None,
            )
            .or_else(|_| {
                CreateFileW(
                    PCWSTR(path_ptr),
                    0x8000_0000,
                    FILE_SHARE_READ | FILE_SHARE_WRITE,
                    None,
                    OPEN_EXISTING,
                    FILE_ATTRIBUTE_NORMAL,
                    None,
                )
            })
        };
        let Ok(handle) = h else {
            continue;
        };

        let queried = query_single_battery(handle);
        unsafe {
            let _ = CloseHandle(handle);
        }

        let Some((info, status_opt, temp_c, mfg_date)) = queried else {
            continue;
        };

        details.available = true;
        if (info.Capabilities & BATTERY_CAPACITY_RELATIVE) != 0 {
            details.capacity_relative = true;
        }
        if info.DesignedCapacity != 0 && info.DesignedCapacity != BATTERY_UNKNOWN_CAPACITY {
            design_sum += info.DesignedCapacity as u64;
            has_design = true;
        }
        if info.FullChargedCapacity != 0 && info.FullChargedCapacity != BATTERY_UNKNOWN_CAPACITY {
            full_sum += info.FullChargedCapacity as u64;
            has_full = true;
        }
        if info.CycleCount > 0 {
            max_cycles = Some(max_cycles.map_or(info.CycleCount, |m| m.max(info.CycleCount)));
        }
        if details.temperature_c.is_none() {
            details.temperature_c = temp_c;
        }
        if details.manufacture_date.is_none() {
            details.manufacture_date = mfg_date;
        }

        if let Some(st) = status_opt {
            if st.Capacity != BATTERY_UNKNOWN_CAPACITY {
                current_sum += st.Capacity as u64;
                has_current = true;
            }
            if st.Voltage != 0 && st.Voltage != BATTERY_UNKNOWN_VOLTAGE && details.voltage_mv.is_none() {
                details.voltage_mv = Some(st.Voltage);
            }
            if let Some(r) = normalize_rate_mw(st.Rate, st.PowerState) {
                rate_sum += r as i64;
                has_rate = true;
            }
            details.power_online |= (st.PowerState & BATTERY_POWER_ON_LINE) != 0;
            details.charging |= (st.PowerState & BATTERY_CHARGING) != 0;
            details.discharging |= (st.PowerState & BATTERY_DISCHARGING) != 0;
            details.critical |= (st.PowerState & BATTERY_CRITICAL) != 0;
        }
    }

    unsafe {
        let _ = SetupDiDestroyDeviceInfoList(hdev);
    }

    if details.available {
        details.design_capacity_mwh = has_design.then(|| design_sum.min(u32::MAX as u64) as u32);
        details.full_charge_capacity_mwh = has_full.then(|| full_sum.min(u32::MAX as u64) as u32);
        details.current_capacity_mwh = has_current.then(|| current_sum.min(u32::MAX as u64) as u32);
        details.cycle_count = max_cycles;
        details.rate_mw = has_rate.then(|| rate_sum.clamp(i32::MIN as i64, i32::MAX as i64) as i32);
        details.health_pct =
            compute_health_pct(details.full_charge_capacity_mwh, details.design_capacity_mwh);
        details.charge_pct_precise =
            compute_charge_pct(details.current_capacity_mwh, details.full_charge_capacity_mwh);
    }

    details
}

fn refresh_battery_details() {
    let det = read_battery_details();
    if let Ok(mut s) = snap_arc().lock() {
        s.battery_details = det;
    }
}

// ============================================================================
// MTA Worker Thread
// ============================================================================

fn worker_loop(rx: Receiver<Cmd>, tx: Sender<Cmd>, core_raw: isize) {
    unsafe {
        let _ = RoInitialize(RO_INIT_MULTITHREADED);
    }

    let mut media_watcher = MediaWatcher::new(tx.clone());

    while let Ok(cmd) = rx.recv() {
        match cmd {
            Cmd::Shutdown => break,
            Cmd::RefreshAll => {
                refresh_battery_details();
                refresh_radios();
                refresh_wifi(false, &tx);
                refresh_bluetooth();
                refresh_audio_devices();
                refresh_brightness();
                media_watcher.refresh();
                notify_core(core_raw);
            }
            Cmd::RefreshWifi(scan) => {
                refresh_radios();
                refresh_wifi(scan, &tx);
                notify_core(core_raw);
            }
            Cmd::RefreshBt => {
                refresh_radios();
                refresh_bluetooth();
                notify_core(core_raw);
            }
            Cmd::RefreshAudio => {
                refresh_audio_devices();
                notify_core(core_raw);
            }
            Cmd::RefreshBattery => {
                refresh_battery_details();
                notify_core(core_raw);
            }
            Cmd::RefreshMedia => {
                let mut extra_shutdown = false;
                while let Ok(next) = rx.try_recv() {
                    match next {
                        Cmd::RefreshMedia => {}
                        Cmd::Shutdown => {
                            extra_shutdown = true;
                            break;
                        }
                        other => {
                            let _ = tx.send(other);
                            break;
                        }
                    }
                }
                media_watcher.refresh();
                notify_core(core_raw);
                if extra_shutdown {
                    break;
                }
            }
            Cmd::SetBrightness(mut pct) => {
                // Coalesce rapid slider updates
                let mut extra_shutdown = false;
                while let Ok(next) = rx.try_recv() {
                    match next {
                        Cmd::SetBrightness(p) => pct = p,
                        Cmd::Shutdown => {
                            extra_shutdown = true;
                            break;
                        }
                        other => {
                            let _ = tx.send(other);
                            break;
                        }
                    }
                }
                apply_brightness(pct);
                if extra_shutdown {
                    break;
                }
            }
            Cmd::SetWifiRadio(on) => {
                set_winrt_radio(RadioKind::WiFi, on);
                refresh_radios();
                refresh_wifi(false, &tx);
                notify_core(core_raw);
            }
            Cmd::SetBtRadio(on) => {
                set_winrt_radio(RadioKind::Bluetooth, on);
                refresh_radios();
                refresh_bluetooth();
                notify_core(core_raw);
            }
            Cmd::ConnectWifi(ssid, gen) => {
                if WIFI_CONNECT_GEN.load(Ordering::Acquire) != gen {
                    continue;
                }
                match wlan_connect_ssid(&ssid) {
                    Ok(()) => {
                        spawn_wifi_connect_watch(tx.clone(), ssid, gen, false);
                    }
                    Err(_) => {
                        if WIFI_CONNECT_GEN.load(Ordering::Acquire) == gen {
                            if let Ok(mut s) = snap_arc().lock() {
                                s.wifi_connecting_ssid = None;
                            }
                        }
                        refresh_wifi(false, &tx);
                        notify_core(core_raw);
                    }
                }
            }
            Cmd::ConnectWifiWithPassword {
                ssid,
                password,
                auth,
                cipher,
                gen,
            } => {
                if WIFI_CONNECT_GEN.load(Ordering::Acquire) != gen {
                    continue;
                }
                match wlan_connect_with_password(&ssid, &password, auth, cipher) {
                    Ok(()) => {
                        spawn_wifi_connect_watch(tx.clone(), ssid, gen, true);
                    }
                    Err(err_msg) => {
                        if WIFI_CONNECT_GEN.load(Ordering::Acquire) == gen {
                            if let Ok(mut s) = snap_arc().lock() {
                                s.wifi_connecting_ssid = None;
                                s.wifi_error = Some((ssid, err_msg));
                            }
                        }
                        refresh_wifi(false, &tx);
                        notify_core(core_raw);
                    }
                }
            }
            Cmd::FinishWifiConnect {
                gen,
                expected_ssid,
                temp_profile,
            } => {
                refresh_wifi(false, &tx);
                let failed = if WIFI_CONNECT_GEN.load(Ordering::Acquire) == gen {
                    snap_arc()
                        .lock()
                        .map(|s| s.wifi_ssid.as_deref() != Some(expected_ssid.as_str()))
                        .unwrap_or(false)
                } else {
                    false
                };
                if failed {
                    if temp_profile {
                        wlan_delete_profile(&expected_ssid);
                        refresh_wifi(false, &tx);
                    }
                    if WIFI_CONNECT_GEN.load(Ordering::Acquire) == gen {
                        if let Ok(mut s) = snap_arc().lock() {
                            s.wifi_connecting_ssid = None;
                            if temp_profile {
                                s.wifi_error = Some((
                                    expected_ssid,
                                    "Incorrect password or connection failed".to_string(),
                                ));
                            }
                        }
                    }
                }
                notify_core(core_raw);
            }
            Cmd::DisconnectWifi => {
                wlan_disconnect();
                thread::sleep(Duration::from_millis(300));
                refresh_wifi(false, &tx);
                notify_core(core_raw);
            }
            Cmd::ToggleBtDevice {
                address,
                name,
                currently_connected,
                gen,
            } => {
                if BT_ACTION_GEN.load(Ordering::Acquire) != gen {
                    continue;
                }
                let want_connected = !currently_connected;
                if want_connected {
                    if !bt_audio_oneshot(address, &name, true) {
                        bt_connect_fallback(address);
                    }
                } else {
                    let _ = bt_audio_oneshot(address, &name, false);
                    let _ = bt_ioctl_disconnect(address);
                }
                let tx_watch = tx.clone();
                let _ = thread::Builder::new()
                    .name("bt-action-watch".into())
                    .spawn(move || {
                        for delay_ms in [500_u64, 700, 900, 1200, 1500, 2000] {
                            thread::sleep(Duration::from_millis(delay_ms));
                            if BT_ACTION_GEN.load(Ordering::Acquire) != gen {
                                return;
                            }
                            if tx_watch.send(Cmd::RefreshBt).is_err() {
                                return;
                            }
                            let _ = tx_watch.send(Cmd::RefreshAudio);
                            let done = snap_arc()
                                .lock()
                                .map(|s| {
                                    s.bt_busy_addr != Some(address)
                                        || s.bt_devices
                                            .iter()
                                            .any(|d| d.address == address && d.connected == want_connected)
                                })
                                .unwrap_or(false);
                            if done {
                                if let Ok(mut s) = snap_arc().lock() {
                                    if s.bt_busy_addr == Some(address) {
                                        s.bt_busy_addr = None;
                                    }
                                }
                                return;
                            }
                        }
                        if BT_ACTION_GEN.load(Ordering::Acquire) == gen {
                            let _ = tx_watch.send(Cmd::FinishBtAction(gen));
                        }
                    });
                notify_core(core_raw);
            }
            Cmd::FinishBtAction(gen) => {
                refresh_bluetooth();
                refresh_audio_devices();
                if BT_ACTION_GEN.load(Ordering::Acquire) == gen {
                    if let Ok(mut s) = snap_arc().lock() {
                        s.bt_busy_addr = None;
                    }
                }
                notify_core(core_raw);
            }
            Cmd::MediaAction(act) => {
                media_watcher.perform_action(act);
                thread::sleep(Duration::from_millis(120));
                media_watcher.refresh();
                notify_core(core_raw);
            }
            Cmd::MediaSeek(position_secs) => {
                media_watcher.seek(position_secs);
                media_watcher.refresh();
                notify_core(core_raw);
            }
            Cmd::MediaToggleShuffle => {
                media_watcher.toggle_shuffle();
                media_watcher.refresh();
                notify_core(core_raw);
            }
        }
    }

    media_watcher.detach_all();
    unsafe {
        RoUninitialize();
    }
}

fn notify_core(core_raw: isize) {
    if core_raw != 0 {
        let hwnd = HWND(core_raw as *mut c_void);
        unsafe {
            let _ = PostMessageW(hwnd, WM_APP_SYSCTRL_UPDATED, WPARAM(0), LPARAM(0));
        }
    }
}

fn spawn_wifi_connect_watch(tx_watch: Sender<Cmd>, ssid: String, gen: u64, temp_profile: bool) {
    let delays: &[u64] = if temp_profile {
        &[500, 800, 1000, 1200, 1500, 1800, 2200]
    } else {
        &[400, 700, 900, 1100, 1400, 1800, 2200]
    };
    let _ = thread::Builder::new()
        .name("wifi-connect-watch".into())
        .spawn(move || {
            for &delay_ms in delays {
                thread::sleep(Duration::from_millis(delay_ms));
                if WIFI_CONNECT_GEN.load(Ordering::Acquire) != gen {
                    return;
                }
                let done = snap_arc()
                    .lock()
                    .map(|mut s| {
                        if !s.wifi_on {
                            return true;
                        }
                        if s.wifi_ssid.as_deref() == Some(ssid.as_str()) {
                            s.wifi_connecting_ssid = None;
                            s.wifi_error = None;
                            return true;
                        }
                        false
                    })
                    .unwrap_or(false);
                if done {
                    return;
                }
                if tx_watch.send(Cmd::RefreshWifi(false)).is_err() {
                    return;
                }
            }
            thread::sleep(Duration::from_millis(500));
            if WIFI_CONNECT_GEN.load(Ordering::Acquire) == gen {
                let _ = tx_watch.send(Cmd::FinishWifiConnect {
                    gen,
                    expected_ssid: ssid,
                    temp_profile,
                });
            }
        });
}

// ============================================================================
// Radios (WinRT Windows.Devices.Radios)
// ============================================================================

fn refresh_radios() {
    let Ok(op) = Radio::GetRadiosAsync() else {
        return;
    };
    let Ok(radios) = op.get() else {
        return;
    };
    let mut wifi_avail = false;
    let mut wifi_on = false;
    let mut bt_avail = false;
    let mut bt_on = false;

    for radio in radios {
        let Ok(kind) = radio.Kind() else { continue };
        let Ok(state) = radio.State() else { continue };
        let is_on = state == RadioState::On;
        if kind == RadioKind::WiFi {
            wifi_avail = true;
            wifi_on = is_on;
        } else if kind == RadioKind::Bluetooth {
            bt_avail = true;
            bt_on = is_on;
        }
    }

    if let Ok(mut s) = snap_arc().lock() {
        if wifi_avail {
            s.wifi_available = true;
            s.wifi_on = wifi_on;
        }
        if bt_avail {
            s.bt_available = true;
            s.bt_on = bt_on;
        }
    }
}

fn set_winrt_radio(target: RadioKind, on: bool) {
    let Ok(op) = Radio::GetRadiosAsync() else {
        return;
    };
    let Ok(radios) = op.get() else {
        return;
    };
    let desired = if on { RadioState::On } else { RadioState::Off };
    for radio in radios {
        if radio.Kind() == Ok(target) {
            if let Ok(set_op) = radio.SetStateAsync(desired) {
                let _ = set_op.get();
            }
        }
    }
}

// ============================================================================
// Wi-Fi (wlanapi)
// ============================================================================

fn ssid_to_string(len: u32, raw: &[u8; 32]) -> String {
    let n = (len as usize).min(32);
    String::from_utf8_lossy(&raw[..n]).into_owned()
}

fn map_cipher(cipher: DOT11_CIPHER_ALGORITHM) -> WifiCipherKind {
    if cipher == DOT11_CIPHER_ALGO_TKIP {
        WifiCipherKind::Tkip
    } else if cipher == DOT11_CIPHER_ALGO_CCMP
        || cipher == DOT11_CIPHER_ALGO_CCMP_256
        || cipher == DOT11_CIPHER_ALGO_GCMP
        || cipher == DOT11_CIPHER_ALGO_GCMP_256
    {
        WifiCipherKind::Aes
    } else {
        WifiCipherKind::Aes
    }
}

fn classify_wifi_security(
    secured: bool,
    auth: DOT11_AUTH_ALGORITHM,
    cipher: DOT11_CIPHER_ALGORITHM,
) -> WifiSecurity {
    if !secured || auth == DOT11_AUTH_ALGO_80211_OPEN || auth == DOT11_AUTH_ALGO_OWE {
        WifiSecurity::Open
    } else if auth == DOT11_AUTH_ALGO_WPA3_SAE {
        WifiSecurity::Personal {
            auth: WifiAuthKind::Wpa3Sae,
            cipher: WifiCipherKind::Aes,
        }
    } else if auth == DOT11_AUTH_ALGO_RSNA_PSK {
        WifiSecurity::Personal {
            auth: WifiAuthKind::Wpa2Psk,
            cipher: map_cipher(cipher),
        }
    } else if auth == DOT11_AUTH_ALGO_WPA_PSK {
        WifiSecurity::Personal {
            auth: WifiAuthKind::WpaPsk,
            cipher: map_cipher(cipher),
        }
    } else if auth == DOT11_AUTH_ALGO_RSNA
        || auth == DOT11_AUTH_ALGO_WPA
        || auth == DOT11_AUTH_ALGO_WPA3
        || auth == DOT11_AUTH_ALGO_WPA3_ENT
    {
        WifiSecurity::Enterprise
    } else {
        WifiSecurity::Unsupported
    }
}

fn auth_rank(auth: WifiAuthKind) -> u8 {
    match auth {
        WifiAuthKind::Wpa3Sae => 3,
        WifiAuthKind::Wpa2Psk => 2,
        WifiAuthKind::WpaPsk => 1,
    }
}

fn merge_wifi_security(a: WifiSecurity, b: WifiSecurity) -> WifiSecurity {
    match (a, b) {
        (
            WifiSecurity::Personal {
                auth: aa,
                cipher: ac,
            },
            WifiSecurity::Personal {
                auth: ba,
                cipher: bc,
            },
        ) => {
            let auth = if auth_rank(ba) > auth_rank(aa) {
                ba
            } else {
                aa
            };
            let cipher = if ac == WifiCipherKind::Aes || bc == WifiCipherKind::Aes {
                WifiCipherKind::Aes
            } else {
                WifiCipherKind::Tkip
            };
            WifiSecurity::Personal { auth, cipher }
        }
        (p @ WifiSecurity::Personal { .. }, _) | (_, p @ WifiSecurity::Personal { .. }) => p,
        (WifiSecurity::Enterprise, _) | (_, WifiSecurity::Enterprise) => WifiSecurity::Enterprise,
        (WifiSecurity::Unsupported, _) | (_, WifiSecurity::Unsupported) => {
            WifiSecurity::Unsupported
        }
        (WifiSecurity::Open, WifiSecurity::Open) => WifiSecurity::Open,
    }
}

pub(crate) fn validate_wifi_passphrase(password: &str) -> Result<(), &'static str> {
    let len = password.chars().count();
    if len < 8 {
        Err("Password must be at least 8 characters")
    } else if len > 63 {
        Err("Password must be 63 characters or fewer")
    } else {
        Ok(())
    }
}

fn xml_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(ch),
        }
    }
    out
}

fn ssid_to_hex(ssid: &str) -> String {
    let mut out = String::with_capacity(ssid.len() * 2);
    for b in ssid.as_bytes() {
        use std::fmt::Write;
        let _ = write!(&mut out, "{b:02X}");
    }
    out
}

pub(crate) fn build_wlan_profile_xml(
    ssid: &str,
    password: &str,
    auth: WifiAuthKind,
    cipher: WifiCipherKind,
) -> String {
    let ssid_esc = xml_escape(ssid);
    let pass_esc = xml_escape(password);
    let hex = ssid_to_hex(ssid);
    let auth_str = match auth {
        WifiAuthKind::Wpa3Sae => "WPA3SAE",
        WifiAuthKind::Wpa2Psk => "WPA2PSK",
        WifiAuthKind::WpaPsk => "WPAPSK",
    };
    let enc_str = match cipher {
        WifiCipherKind::Aes => "AES",
        WifiCipherKind::Tkip => "TKIP",
    };
    format!(
        r#"<?xml version="1.0"?>
<WLANProfile xmlns="http://www.microsoft.com/networking/WLAN/profile/v1">
    <name>{ssid_esc}</name>
    <SSIDConfig>
        <SSID>
            <hex>{hex}</hex>
            <name>{ssid_esc}</name>
        </SSID>
    </SSIDConfig>
    <connectionType>ESS</connectionType>
    <connectionMode>auto</connectionMode>
    <MSM>
        <security>
            <authEncryption>
                <authentication>{auth_str}</authentication>
                <encryption>{enc_str}</encryption>
                <useOneX>false</useOneX>
            </authEncryption>
            <sharedKey>
                <keyType>passPhrase</keyType>
                <protected>false</protected>
                <keyMaterial>{pass_esc}</keyMaterial>
            </sharedKey>
        </security>
    </MSM>
</WLANProfile>"#
    )
}

fn normalize_profile_bss_type(raw: DOT11_BSS_TYPE) -> DOT11_BSS_TYPE {
    if raw.0 == 0 {
        dot11_BSS_type_infrastructure
    } else {
        raw
    }
}

fn normalize_discovery_bss_type(raw: DOT11_BSS_TYPE) -> DOT11_BSS_TYPE {
    if raw == dot11_BSS_type_independent {
        dot11_BSS_type_independent
    } else {
        dot11_BSS_type_infrastructure
    }
}

fn pick_wifi_interface_index(states: &[WLAN_INTERFACE_STATE]) -> Option<usize> {
    if states.is_empty() {
        return None;
    }
    states
        .iter()
        .position(|&st| st == wlan_interface_state_connected)
        .or_else(|| states.iter().position(|&st| st != wlan_interface_state_not_ready))
        .or(Some(0))
}

unsafe fn pick_wifi_interface(
    list: &WLAN_INTERFACE_INFO_LIST,
) -> Option<(GUID, WLAN_INTERFACE_STATE)> {
    let count = list.dwNumberOfItems as usize;
    if count == 0 {
        return None;
    }
    let ifaces = std::slice::from_raw_parts(list.InterfaceInfo.as_ptr(), count);
    let states: Vec<WLAN_INTERFACE_STATE> = ifaces.iter().map(|i| i.isState).collect();
    let idx = pick_wifi_interface_index(&states)?;
    Some((ifaces[idx].InterfaceGuid, ifaces[idx].isState))
}

fn extract_wide_z(buf: &[u16]) -> Option<Vec<u16>> {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    if end == 0 {
        return None;
    }
    let mut out = buf[..end].to_vec();
    out.push(0);
    Some(out)
}

fn refresh_wifi(trigger_scan: bool, tx: &Sender<Cmd>) {
    unsafe {
        let mut neg_ver: u32 = 0;
        let mut handle = HANDLE::default();
        if WlanOpenHandle(2, None, &mut neg_ver, &mut handle) != 0 {
            if let Ok(mut s) = snap_arc().lock() {
                s.wifi_scanning = false;
            }
            return;
        }

        let mut list_ptr: *mut WLAN_INTERFACE_INFO_LIST = std::ptr::null_mut();
        if WlanEnumInterfaces(handle, None, &mut list_ptr) != 0 || list_ptr.is_null() {
            let _ = WlanCloseHandle(handle, None);
            if let Ok(mut s) = snap_arc().lock() {
                s.wifi_scanning = false;
            }
            return;
        }

        let Some((guid, iface_state)) = pick_wifi_interface(&*list_ptr) else {
            WlanFreeMemory(list_ptr as *const c_void);
            let _ = WlanCloseHandle(handle, None);
            if let Ok(mut s) = snap_arc().lock() {
                s.wifi_available = false;
                s.wifi_ssid = None;
                s.wifi_networks.clear();
                s.wifi_scanning = false;
                s.wifi_connecting_ssid = None;
            }
            return;
        };

        if trigger_scan {
            let _ = WlanScan(handle, &guid, None, None, None);
            let tx_delayed = tx.clone();
            thread::spawn(move || {
                thread::sleep(Duration::from_millis(1500));
                let _ = tx_delayed.send(Cmd::RefreshWifi(false));
            });
        }

        // Query current connection
        let mut cur_ssid: Option<String> = None;
        let mut cur_signal: u8 = 0;
        let mut os_connecting_ssid: Option<String> = None;
        let mut data_size: u32 = 0;
        let mut data_ptr: *mut c_void = std::ptr::null_mut();
        if WlanQueryInterface(
            handle,
            &guid,
            wlan_intf_opcode_current_connection,
            None,
            &mut data_size,
            &mut data_ptr,
            None,
        ) == 0
            && !data_ptr.is_null()
        {
            let attrs = &*(data_ptr as *const WLAN_CONNECTION_ATTRIBUTES);
            let dot = &attrs.wlanAssociationAttributes.dot11Ssid;
            let s = ssid_to_string(dot.uSSIDLength, &dot.ucSSID);
            if !s.is_empty() {
                if attrs.isState == wlan_interface_state_connected {
                    cur_ssid = Some(s);
                    cur_signal = attrs.wlanAssociationAttributes.wlanSignalQuality.min(100) as u8;
                } else if attrs.isState == wlan_interface_state_associating
                    || attrs.isState == wlan_interface_state_authenticating
                    || attrs.isState == wlan_interface_state_discovering
                {
                    os_connecting_ssid = Some(s);
                }
            }
            WlanFreeMemory(data_ptr);
        }

        // Available networks
        let mut net_list_ptr: *mut WLAN_AVAILABLE_NETWORK_LIST = std::ptr::null_mut();
        let mut dedup: HashMap<String, WifiNetwork> = HashMap::new();
        if WlanGetAvailableNetworkList(
            handle,
            &guid,
            WLAN_AVAILABLE_NETWORK_INCLUDE_ALL_MANUAL_HIDDEN_PROFILES,
            None,
            &mut net_list_ptr,
        ) == 0
            && !net_list_ptr.is_null()
        {
            let net_count = (*net_list_ptr).dwNumberOfItems as usize;
            let nets_slice = std::slice::from_raw_parts(
                (*net_list_ptr).Network.as_ptr(),
                net_count,
            );
            for net in nets_slice {
                let ssid = ssid_to_string(net.dot11Ssid.uSSIDLength, &net.dot11Ssid.ucSSID);
                if ssid.is_empty() {
                    continue;
                }
                let signal = net.wlanSignalQuality.min(100) as u8;
                let secured = net.bSecurityEnabled.as_bool();
                let connected = cur_ssid.as_deref() == Some(ssid.as_str())
                    || (iface_state == wlan_interface_state_connected
                        && (net.dwFlags & WLAN_AVAILABLE_NETWORK_CONNECTED) != 0);
                if cur_ssid.is_none() && connected {
                    cur_ssid = Some(ssid.clone());
                    cur_signal = signal;
                }
                let has_profile = (net.dwFlags & WLAN_AVAILABLE_NETWORK_HAS_PROFILE) != 0;
                let security = classify_wifi_security(
                    secured,
                    net.dot11DefaultAuthAlgorithm,
                    net.dot11DefaultCipherAlgorithm,
                );

                dedup
                    .entry(ssid.clone())
                    .and_modify(|e| {
                        e.signal = e.signal.max(signal);
                        e.connected |= connected;
                        e.has_profile |= has_profile;
                        e.secured |= secured;
                        e.security = merge_wifi_security(e.security, security);
                    })
                    .or_insert(WifiNetwork {
                        ssid,
                        signal,
                        secured,
                        connected,
                        has_profile,
                        security,
                    });
            }
            WlanFreeMemory(net_list_ptr as *const c_void);
        }

        let mut networks: Vec<WifiNetwork> = dedup.into_values().collect();
        networks.sort_by(|a, b| {
            b.connected
                .cmp(&a.connected)
                .then_with(|| b.has_profile.cmp(&a.has_profile))
                .then_with(|| b.signal.cmp(&a.signal))
                .then_with(|| a.ssid.cmp(&b.ssid))
        });

        WlanFreeMemory(list_ptr as *const c_void);
        let _ = WlanCloseHandle(handle, None);

        if let Ok(mut s) = snap_arc().lock() {
            s.wifi_available = true;
            s.wifi_ssid = cur_ssid.clone();
            s.wifi_signal = cur_signal;
            s.wifi_networks = networks;
            if !trigger_scan {
                s.wifi_scanning = false;
            }
            if !s.wifi_on {
                s.wifi_connecting_ssid = None;
            } else if cur_ssid.is_some() && s.wifi_connecting_ssid == cur_ssid {
                s.wifi_connecting_ssid = None;
                s.wifi_error = None;
            } else if os_connecting_ssid.is_some() {
                s.wifi_connecting_ssid = os_connecting_ssid;
            }
        }
    }
}

fn wlan_connect_ssid(ssid: &str) -> Result<(), u32> {
    unsafe {
        let mut neg_ver: u32 = 0;
        let mut handle = HANDLE::default();
        let rc = WlanOpenHandle(2, None, &mut neg_ver, &mut handle);
        if rc != 0 {
            log::warn!("WlanOpenHandle failed for '{ssid}' (win32 error {rc})");
            return Err(rc);
        }

        let mut list_ptr: *mut WLAN_INTERFACE_INFO_LIST = std::ptr::null_mut();
        let enum_rc = WlanEnumInterfaces(handle, None, &mut list_ptr);
        if enum_rc != 0 || list_ptr.is_null() {
            let _ = WlanCloseHandle(handle, None);
            let err = if enum_rc != 0 {
                enum_rc
            } else {
                ERROR_INVALID_PARAMETER.0
            };
            log::warn!("WlanEnumInterfaces failed for '{ssid}' (win32 error {err})");
            return Err(err);
        }

        let Some((guid, _)) = pick_wifi_interface(&*list_ptr) else {
            WlanFreeMemory(list_ptr as *const c_void);
            let _ = WlanCloseHandle(handle, None);
            log::warn!("No Wi-Fi interface found for '{ssid}'");
            return Err(ERROR_INVALID_PARAMETER.0);
        };

        let mut saved_match: Option<(Vec<u16>, DOT11_BSS_TYPE)> = None;
        let mut open_match: Option<(DOT11_SSID, DOT11_BSS_TYPE)> = None;
        let mut seen_bss: Option<DOT11_BSS_TYPE> = None;

        let mut net_list_ptr: *mut WLAN_AVAILABLE_NETWORK_LIST = std::ptr::null_mut();
        if WlanGetAvailableNetworkList(
            handle,
            &guid,
            WLAN_AVAILABLE_NETWORK_INCLUDE_ALL_MANUAL_HIDDEN_PROFILES,
            None,
            &mut net_list_ptr,
        ) == 0
            && !net_list_ptr.is_null()
        {
            let net_count = (*net_list_ptr).dwNumberOfItems as usize;
            let nets: &[WLAN_AVAILABLE_NETWORK] =
                std::slice::from_raw_parts((*net_list_ptr).Network.as_ptr(), net_count);
            for net in nets {
                let s = ssid_to_string(net.dot11Ssid.uSSIDLength, &net.dot11Ssid.ucSSID);
                if s != ssid {
                    continue;
                }
                if seen_bss.is_none() {
                    seen_bss = Some(net.dot11BssType);
                }
                if saved_match.is_none() && (net.dwFlags & WLAN_AVAILABLE_NETWORK_HAS_PROFILE) != 0 {
                    if let Some(w) = extract_wide_z(&net.strProfileName) {
                        saved_match = Some((w, net.dot11BssType));
                    }
                }
                if open_match.is_none() && !net.bSecurityEnabled.as_bool() {
                    open_match = Some((net.dot11Ssid, net.dot11BssType));
                }
            }
            WlanFreeMemory(net_list_ptr as *const c_void);
        }

        if saved_match.is_none() && open_match.is_none() {
            let mut prof_list_ptr: *mut WLAN_PROFILE_INFO_LIST = std::ptr::null_mut();
            if WlanGetProfileList(handle, &guid, None, &mut prof_list_ptr) == 0
                && !prof_list_ptr.is_null()
            {
                let prof_count = (*prof_list_ptr).dwNumberOfItems as usize;
                let profs: &[WLAN_PROFILE_INFO] =
                    std::slice::from_raw_parts((*prof_list_ptr).ProfileInfo.as_ptr(), prof_count);
                for prof in profs {
                    if let Some(w) = extract_wide_z(&prof.strProfileName) {
                        let name = String::from_utf16_lossy(&w[..w.len() - 1]);
                        if name == ssid {
                            saved_match =
                                Some((w, seen_bss.unwrap_or(dot11_BSS_type_infrastructure)));
                            break;
                        }
                    }
                }
                WlanFreeMemory(prof_list_ptr as *const c_void);
            }
        }

        let connect_with_profile = |wide: &[u16], raw_bss: DOT11_BSS_TYPE| -> u32 {
            let bss = normalize_profile_bss_type(raw_bss);
            let mut params = WLAN_CONNECTION_PARAMETERS {
                wlanConnectionMode: wlan_connection_mode_profile,
                strProfile: PCWSTR(wide.as_ptr()),
                pDot11Ssid: std::ptr::null_mut(),
                pDesiredBssidList: std::ptr::null_mut(),
                dot11BssType: bss,
                dwFlags: 0,
            };
            let mut rc = WlanConnect(handle, &guid, &params, None);
            if rc == ERROR_INVALID_PARAMETER.0 && bss != dot11_BSS_type_any {
                params.dot11BssType = dot11_BSS_type_any;
                rc = WlanConnect(handle, &guid, &params, None);
            }
            rc
        };

        let rc = if let Some((wide, raw_bss)) = saved_match {
            connect_with_profile(&wide, raw_bss)
        } else if let Some((mut dot11_ssid, raw_bss)) = open_match {
            let bss = normalize_discovery_bss_type(raw_bss);
            let params = WLAN_CONNECTION_PARAMETERS {
                wlanConnectionMode: wlan_connection_mode_discovery_unsecure,
                strProfile: PCWSTR::null(),
                pDot11Ssid: &mut dot11_ssid,
                pDesiredBssidList: std::ptr::null_mut(),
                dot11BssType: bss,
                dwFlags: 0,
            };
            WlanConnect(handle, &guid, &params, None)
        } else {
            let wide: Vec<u16> = OsStr::new(ssid).encode_wide().chain(Some(0)).collect();
            connect_with_profile(&wide, dot11_BSS_type_infrastructure)
        };

        if rc == 0 {
            log::info!("WlanConnect initiated for '{ssid}'");
        } else {
            log::warn!("WlanConnect failed for '{ssid}' (win32 error {rc})");
        }

        WlanFreeMemory(list_ptr as *const c_void);
        let _ = WlanCloseHandle(handle, None);
        if rc == 0 {
            Ok(())
        } else {
            Err(rc)
        }
    }
}

fn wlan_connect_with_password(
    ssid: &str,
    password: &str,
    auth: WifiAuthKind,
    cipher: WifiCipherKind,
) -> Result<(), String> {
    if let Err(msg) = validate_wifi_passphrase(password) {
        return Err(msg.to_string());
    }
    let xml = build_wlan_profile_xml(ssid, password, auth, cipher);
    let xml_w: Vec<u16> = OsStr::new(&xml).encode_wide().chain(Some(0)).collect();
    let ssid_w: Vec<u16> = OsStr::new(ssid).encode_wide().chain(Some(0)).collect();

    unsafe {
        let mut neg_ver: u32 = 0;
        let mut handle = HANDLE::default();
        let rc = WlanOpenHandle(2, None, &mut neg_ver, &mut handle);
        if rc != 0 {
            log::warn!("WlanOpenHandle failed for '{ssid}' (win32 error {rc})");
            return Err("Wi-Fi service unavailable".to_string());
        }

        let mut list_ptr: *mut WLAN_INTERFACE_INFO_LIST = std::ptr::null_mut();
        let enum_rc = WlanEnumInterfaces(handle, None, &mut list_ptr);
        if enum_rc != 0 || list_ptr.is_null() {
            let _ = WlanCloseHandle(handle, None);
            return Err("No Wi-Fi adapter found".to_string());
        }

        let Some((guid, _)) = pick_wifi_interface(&*list_ptr) else {
            WlanFreeMemory(list_ptr as *const c_void);
            let _ = WlanCloseHandle(handle, None);
            return Err("No Wi-Fi adapter found".to_string());
        };

        let mut reason: u32 = 0;
        let mut set_rc = WlanSetProfile(
            handle,
            &guid,
            0,
            PCWSTR(xml_w.as_ptr()),
            PCWSTR::null(),
            true,
            None,
            &mut reason,
        );
        if set_rc == ERROR_ACCESS_DENIED.0 {
            set_rc = WlanSetProfile(
                handle,
                &guid,
                WLAN_PROFILE_USER,
                PCWSTR(xml_w.as_ptr()),
                PCWSTR::null(),
                true,
                None,
                &mut reason,
            );
        }
        if set_rc != 0 {
            log::warn!("WlanSetProfile failed for '{ssid}' (error {set_rc}, reason {reason})");
            WlanFreeMemory(list_ptr as *const c_void);
            let _ = WlanCloseHandle(handle, None);
            return Err("Invalid password or profile".to_string());
        }

        let mut params = WLAN_CONNECTION_PARAMETERS {
            wlanConnectionMode: wlan_connection_mode_profile,
            strProfile: PCWSTR(ssid_w.as_ptr()),
            pDot11Ssid: std::ptr::null_mut(),
            pDesiredBssidList: std::ptr::null_mut(),
            dot11BssType: dot11_BSS_type_infrastructure,
            dwFlags: 0,
        };
        let mut conn_rc = WlanConnect(handle, &guid, &params, None);
        if conn_rc == ERROR_INVALID_PARAMETER.0 {
            params.dot11BssType = dot11_BSS_type_any;
            conn_rc = WlanConnect(handle, &guid, &params, None);
        }
        if conn_rc != 0 {
            log::warn!("WlanConnect failed for '{ssid}' (win32 error {conn_rc}); removing temp profile");
            let _ = WlanDeleteProfile(handle, &guid, PCWSTR(ssid_w.as_ptr()), None);
            WlanFreeMemory(list_ptr as *const c_void);
            let _ = WlanCloseHandle(handle, None);
            return Err("Could not connect to network".to_string());
        }

        log::info!("WlanConnect (inline profile) initiated for '{ssid}'");
        WlanFreeMemory(list_ptr as *const c_void);
        let _ = WlanCloseHandle(handle, None);
        Ok(())
    }
}

fn wlan_delete_profile(ssid: &str) {
    let ssid_w: Vec<u16> = OsStr::new(ssid).encode_wide().chain(Some(0)).collect();
    unsafe {
        let mut neg_ver: u32 = 0;
        let mut handle = HANDLE::default();
        if WlanOpenHandle(2, None, &mut neg_ver, &mut handle) != 0 {
            return;
        }
        let mut list_ptr: *mut WLAN_INTERFACE_INFO_LIST = std::ptr::null_mut();
        if WlanEnumInterfaces(handle, None, &mut list_ptr) == 0 && !list_ptr.is_null() {
            if let Some((guid, _)) = pick_wifi_interface(&*list_ptr) {
                let rc = WlanDeleteProfile(handle, &guid, PCWSTR(ssid_w.as_ptr()), None);
                if rc != 0 {
                    log::warn!("WlanDeleteProfile failed for '{ssid}' (win32 error {rc})");
                }
            }
            WlanFreeMemory(list_ptr as *const c_void);
        }
        let _ = WlanCloseHandle(handle, None);
    }
}

fn wlan_disconnect() {
    unsafe {
        let mut neg_ver: u32 = 0;
        let mut handle = HANDLE::default();
        if WlanOpenHandle(2, None, &mut neg_ver, &mut handle) != 0 {
            return;
        }
        let mut list_ptr: *mut WLAN_INTERFACE_INFO_LIST = std::ptr::null_mut();
        if WlanEnumInterfaces(handle, None, &mut list_ptr) == 0 && !list_ptr.is_null() {
            if let Some((guid, _)) = pick_wifi_interface(&*list_ptr) {
                let rc = WlanDisconnect(handle, &guid, None);
                if rc != 0 {
                    log::warn!("WlanDisconnect failed (win32 error {rc})");
                }
            }
            WlanFreeMemory(list_ptr as *const c_void);
        }
        let _ = WlanCloseHandle(handle, None);
    }
}

// ============================================================================
// Bluetooth (BluetoothAPIs)
// ============================================================================

fn infer_bt_kind(name: &str) -> BtDeviceKind {
    let low = name.to_ascii_lowercase();
    if [
        "buds", "airpods", "pods", "r50i", "ear", "headphone", "headset", "tws", "wh-", "wf-",
    ]
    .iter()
    .any(|k| low.contains(k))
    {
        BtDeviceKind::Earbuds
    } else if [
        "speaker", "select", "jbl", "bose", "boom", "soundbar", "flip", "charge", "motion",
    ]
    .iter()
    .any(|k| low.contains(k))
    {
        BtDeviceKind::Speaker
    } else if low.contains("mouse") || low.contains("trackpad") {
        BtDeviceKind::Mouse
    } else if low.contains("keyboard") || low.contains("kbd") || low.contains("keychron") {
        BtDeviceKind::Keyboard
    } else if [
        "phone", "iphone", "galaxy", "pixel", "note", "redmi", "poco",
    ]
    .iter()
    .any(|k| low.contains(k))
    {
        BtDeviceKind::Phone
    } else {
        BtDeviceKind::Generic
    }
}

fn normalize_bt_name(name: &str) -> String {
    let mut s = name.trim().to_ascii_lowercase();
    for suffix in [
        " hands-free hf audio",
        " hands-free ag",
        " hands-free",
        " avrcp transport",
    ] {
        if let Some(stripped) = s.strip_suffix(suffix) {
            s = stripped.trim().to_string();
        }
    }
    s
}

fn parse_bt_mac_from_instance_id(id: &str) -> Option<u64> {
    if let Some(idx) = id.find("DEV_") {
        let rest = &id[idx + 4..];
        let hex: String = rest
            .chars()
            .take_while(|c| c.is_ascii_hexdigit())
            .take(12)
            .collect();
        if hex.len() == 12 {
            if let Ok(v) = u64::from_str_radix(&hex, 16) {
                if v != 0 {
                    return Some(v);
                }
            }
        }
    }
    for tok in id.split(['\\', '&', '_']) {
        if tok.len() == 12 && tok.chars().all(|c| c.is_ascii_hexdigit()) {
            if let Ok(v) = u64::from_str_radix(tok, 16) {
                if v != 0 {
                    return Some(v);
                }
            }
        }
    }
    None
}

struct PnpBtInfo {
    container_to_mac: HashMap<u128, u64>,
    container_to_bat: HashMap<u128, u8>,
    mac_to_bat: HashMap<u64, u8>,
    name_to_bat: HashMap<String, u8>,
    ble_connected: Vec<(u64, String, Option<u8>)>,
}

const DEVPKEY_BLUETOOTH_BATTERY: DEVPROPKEY = DEVPROPKEY {
    fmtid: GUID::from_u128(0x104EA319_6EE2_4701_BD47_8DDBF425BBE5),
    pid: 2,
};

const DEVPKEY_DEVICE_IS_CONNECTED: DEVPROPKEY = DEVPROPKEY {
    fmtid: GUID::from_u128(0x83DA6326_97A6_4088_9453_A1923F573B29),
    pid: 15,
};

unsafe fn read_devprop_bytes(
    hdevinfo: windows::Win32::Devices::DeviceAndDriverInstallation::HDEVINFO,
    dev_info: &SP_DEVINFO_DATA,
    key: &DEVPROPKEY,
    buf: &mut [u8],
) -> Option<(DEVPROPTYPE, usize)> {
    let mut prop_type = DEVPROPTYPE::default();
    let mut req_size = 0u32;
    if SetupDiGetDevicePropertyW(
        hdevinfo,
        dev_info,
        key,
        &mut prop_type,
        Some(buf),
        Some(&mut req_size),
        0,
    )
    .is_ok()
    {
        Some((prop_type, (req_size as usize).min(buf.len())))
    } else {
        None
    }
}

fn read_pnp_bt_info() -> PnpBtInfo {
    let mut out = PnpBtInfo {
        container_to_mac: HashMap::new(),
        container_to_bat: HashMap::new(),
        mac_to_bat: HashMap::new(),
        name_to_bat: HashMap::new(),
        ble_connected: Vec::new(),
    };

    unsafe {
        let Ok(hdevinfo) = SetupDiGetClassDevsW(None, None, None, DIGCF_ALLCLASSES | DIGCF_PRESENT)
        else {
            return out;
        };

        let mut idx = 0u32;
        let mut dev_info = SP_DEVINFO_DATA {
            cbSize: std::mem::size_of::<SP_DEVINFO_DATA>() as u32,
            ..Default::default()
        };
        let mut id_buf = [0u16; 512];
        let mut prop_buf = [0u8; 512];

        while SetupDiEnumDeviceInfo(hdevinfo, idx, &mut dev_info).is_ok() {
            idx += 1;
            let mut req_chars = 0u32;
            if SetupDiGetDeviceInstanceIdW(
                hdevinfo,
                &dev_info,
                Some(&mut id_buf),
                Some(&mut req_chars),
            )
            .is_err()
            {
                dev_info = SP_DEVINFO_DATA {
                    cbSize: std::mem::size_of::<SP_DEVINFO_DATA>() as u32,
                    ..Default::default()
                };
                continue;
            }
            let len = id_buf.iter().position(|&c| c == 0).unwrap_or(id_buf.len());
            let inst_id = String::from_utf16_lossy(&id_buf[..len]);
            if !inst_id.starts_with("BTH") {
                dev_info = SP_DEVINFO_DATA {
                    cbSize: std::mem::size_of::<SP_DEVINFO_DATA>() as u32,
                    ..Default::default()
                };
                continue;
            }

            let mac = parse_bt_mac_from_instance_id(&inst_id);

            let container_id: Option<u128> = read_devprop_bytes(
                hdevinfo,
                &dev_info,
                &DEVPKEY_Device_ContainerId,
                &mut prop_buf,
            )
            .and_then(|(pt, sz)| {
                if pt == DEVPROP_TYPE_GUID && sz >= 16 {
                    let g = std::ptr::read_unaligned(prop_buf.as_ptr() as *const GUID);
                    Some(g.to_u128())
                } else {
                    None
                }
            });

            let friendly_name: Option<String> = read_devprop_bytes(
                hdevinfo,
                &dev_info,
                &DEVPKEY_Device_FriendlyName,
                &mut prop_buf,
            )
            .and_then(|(pt, sz)| {
                if pt == DEVPROP_TYPE_STRING && sz >= 2 {
                    let u16_slice = std::slice::from_raw_parts(
                        prop_buf.as_ptr() as *const u16,
                        sz / 2,
                    );
                    let end = u16_slice.iter().position(|&c| c == 0).unwrap_or(u16_slice.len());
                    let s = String::from_utf16_lossy(&u16_slice[..end]).trim().to_string();
                    if s.is_empty() { None } else { Some(s) }
                } else {
                    None
                }
            });

            let is_connected = read_devprop_bytes(
                hdevinfo,
                &dev_info,
                &DEVPKEY_DEVICE_IS_CONNECTED,
                &mut prop_buf,
            )
            .map(|(pt, sz)| pt == DEVPROP_TYPE_BOOLEAN && sz >= 1 && prop_buf[0] != 0)
            .unwrap_or(false);

            let bat_pct: Option<u8> = read_devprop_bytes(
                hdevinfo,
                &dev_info,
                &DEVPKEY_BLUETOOTH_BATTERY,
                &mut prop_buf,
            )
            .and_then(|(pt, sz)| {
                if pt == DEVPROP_TYPE_BYTE && sz >= 1 && prop_buf[0] <= 100 {
                    Some(prop_buf[0])
                } else {
                    None
                }
            });

            if let (Some(cid), Some(m)) = (container_id, mac) {
                out.container_to_mac.insert(cid, m);
            }
            if let Some(pct) = bat_pct {
                if let Some(m) = mac {
                    out.mac_to_bat.insert(m, pct);
                }
                if let Some(cid) = container_id {
                    out.container_to_bat.insert(cid, pct);
                }
                if let Some(ref name) = friendly_name {
                    let norm = normalize_bt_name(name);
                    if !norm.is_empty() {
                        out.name_to_bat.insert(norm, pct);
                    }
                }
            }

            if inst_id.starts_with(r"BTHLE\DEV_") && is_connected {
                if let (Some(m), Some(name)) = (mac, friendly_name) {
                    out.ble_connected.push((m, name, bat_pct));
                }
            }

            dev_info = SP_DEVINFO_DATA {
                cbSize: std::mem::size_of::<SP_DEVINFO_DATA>() as u32,
                ..Default::default()
            };
        }

        let _ = SetupDiDestroyDeviceInfoList(hdevinfo);
    }

    out
}

fn refresh_bluetooth() {
    let pnp = read_pnp_bt_info();
    let mac_to_container: HashMap<u64, u128> = pnp
        .container_to_mac
        .iter()
        .map(|(&cid, &mac)| (mac, cid))
        .collect();

    let lookup_bat = |mac: u64, name: &str| -> Option<u8> {
        pnp.mac_to_bat
            .get(&mac)
            .copied()
            .or_else(|| {
                mac_to_container
                    .get(&mac)
                    .and_then(|cid| pnp.container_to_bat.get(cid).copied())
            })
            .or_else(|| {
                let norm = normalize_bt_name(name);
                pnp.name_to_bat.get(&norm).copied()
            })
    };

    unsafe {
        let radio_params = BLUETOOTH_FIND_RADIO_PARAMS {
            dwSize: std::mem::size_of::<BLUETOOTH_FIND_RADIO_PARAMS>() as u32,
        };
        let mut h_radio = HANDLE::default();
        let has_radio = match BluetoothFindFirstRadio(&radio_params, &mut h_radio) {
            Ok(h_find) => {
                if !h_radio.is_invalid() {
                    let _ = CloseHandle(h_radio);
                }
                let _ = BluetoothFindRadioClose(h_find);
                true
            }
            Err(_) => false,
        };

        let mut devices = Vec::new();
        let search = BLUETOOTH_DEVICE_SEARCH_PARAMS {
            dwSize: std::mem::size_of::<BLUETOOTH_DEVICE_SEARCH_PARAMS>() as u32,
            fReturnAuthenticated: true.into(),
            fReturnRemembered: true.into(),
            fReturnUnknown: false.into(),
            fReturnConnected: true.into(),
            fIssueInquiry: false.into(),
            cTimeoutMultiplier: 0,
            hRadio: HANDLE::default(),
        };
        let mut info = BLUETOOTH_DEVICE_INFO {
            dwSize: std::mem::size_of::<BLUETOOTH_DEVICE_INFO>() as u32,
            ..Default::default()
        };
        if let Ok(h_dev_find) = BluetoothFindFirstDevice(&search, &mut info) {
            loop {
                let end = info
                    .szName
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(info.szName.len());
                let name = String::from_utf16_lossy(&info.szName[..end]).trim().to_string();
                if !name.is_empty() {
                    let addr = info.Address.Anonymous.ullLong;
                    let bat = lookup_bat(addr, &name);
                    let kind = infer_bt_kind(&name);
                    devices.push(BtDevice {
                        name,
                        connected: info.fConnected.as_bool(),
                        address: addr,
                        battery_pct: bat,
                        kind,
                    });
                }
                info = BLUETOOTH_DEVICE_INFO {
                    dwSize: std::mem::size_of::<BLUETOOTH_DEVICE_INFO>() as u32,
                    ..Default::default()
                };
                if BluetoothFindNextDevice(h_dev_find, &mut info).is_err() {
                    break;
                }
            }
            let _ = BluetoothFindDeviceClose(h_dev_find);
        }

        for (addr, name, ble_bat) in pnp.ble_connected {
            if devices.iter().any(|d| d.address == addr) {
                continue;
            }
            let bat = ble_bat.or_else(|| lookup_bat(addr, &name));
            let kind = infer_bt_kind(&name);
            devices.push(BtDevice {
                name,
                connected: true,
                address: addr,
                battery_pct: bat,
                kind,
            });
        }

        devices.sort_by(|a, b| {
            b.connected
                .cmp(&a.connected)
                .then_with(|| b.battery_pct.is_some().cmp(&a.battery_pct.is_some()))
                .then_with(|| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()))
        });

        if let Ok(mut s) = snap_arc().lock() {
            if has_radio {
                s.bt_available = true;
            }
            if let Some(busy_addr) = s.bt_busy_addr {
                if devices
                    .iter()
                    .any(|d| d.address == busy_addr && d.connected == s.bt_busy_connecting)
                {
                    s.bt_busy_addr = None;
                }
            }
            s.bt_devices = devices;
        }
    }
}

const KSPROPSETID_BTAUDIO: GUID = GUID::from_u128(0x7fa06c40_b8f6_4c7e_8556_e8c33a12e54d);
const KSPROPERTY_ONESHOT_RECONNECT: u32 = 0;
const KSPROPERTY_ONESHOT_DISCONNECT: u32 = 1;
const IOCTL_BTH_DISCONNECT_DEVICE: u32 = 0x0041_000C;

fn bt_topology_matches_device(topo_id: &str, ep_name: &str, address: u64, bt_name: &str) -> bool {
    if address != 0 {
        let mac_hex = format!("{address:012x}");
        if topo_id.to_ascii_lowercase().contains(&mac_hex) {
            return true;
        }
    }
    let norm_bt = normalize_bt_name(bt_name);
    if !norm_bt.is_empty() {
        let norm_ep = normalize_bt_name(ep_name);
        if !norm_ep.is_empty() && norm_ep == norm_bt {
            return true;
        }
    }
    false
}

fn bt_audio_oneshot(address: u64, name: &str, reconnect: bool) -> bool {
    let prop_id = if reconnect {
        KSPROPERTY_ONESHOT_RECONNECT
    } else {
        KSPROPERTY_ONESHOT_DISCONNECT
    };
    unsafe {
        let Ok(enumerator): Result<IMMDeviceEnumerator, _> =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
        else {
            return false;
        };
        let Ok(collection) = enumerator.EnumAudioEndpoints(
            eRender,
            DEVICE_STATE(DEVICE_STATE_ACTIVE.0 | DEVICE_STATE_UNPLUGGED.0),
        ) else {
            return false;
        };
        let count = collection.GetCount().unwrap_or(0);
        let mut any_ok = false;
        for i in 0..count {
            let Ok(ep) = collection.Item(i) else {
                continue;
            };
            let ep_name = read_mmdevice_name(&ep);
            let Ok(topo): Result<IDeviceTopology, _> = ep.Activate(CLSCTX_ALL, None) else {
                continue;
            };
            let conn_count = topo.GetConnectorCount().unwrap_or(0);
            for ci in 0..conn_count {
                let Ok(conn) = topo.GetConnector(ci) else {
                    continue;
                };
                let Ok(other) = conn.GetConnectedTo() else {
                    continue;
                };
                let Ok(part): Result<IPart, _> = other.cast() else {
                    continue;
                };
                let Ok(dev_topo) = part.GetTopologyObject() else {
                    continue;
                };
                let Ok(id_pwstr) = dev_topo.GetDeviceId() else {
                    continue;
                };
                let topo_id = if !id_pwstr.is_null() {
                    let s = id_pwstr.to_string().unwrap_or_default();
                    windows::Win32::System::Com::CoTaskMemFree(Some(id_pwstr.0 as *const c_void));
                    s
                } else {
                    continue;
                };
                if !bt_topology_matches_device(&topo_id, &ep_name, address, name) {
                    continue;
                }
                let id_w: Vec<u16> = OsStr::new(&topo_id).encode_wide().chain(Some(0)).collect();
                let Ok(filter_dev) = enumerator.GetDevice(PCWSTR(id_w.as_ptr())) else {
                    continue;
                };
                let Ok(ks): Result<IKsControl, _> = filter_dev.Activate(CLSCTX_ALL, None) else {
                    continue;
                };
                let mut bytes: u32 = 0;
                let mut prop = KSIDENTIFIER {
                    Anonymous: KSIDENTIFIER_0 {
                        Anonymous: KSIDENTIFIER_0_0 {
                            Set: KSPROPSETID_BTAUDIO,
                            Id: prop_id,
                            Flags: KSPROPERTY_TYPE_GET,
                        },
                    },
                };
                let mut ok = ks
                    .KsProperty(
                        &prop,
                        std::mem::size_of::<KSIDENTIFIER>() as u32,
                        std::ptr::null_mut(),
                        0,
                        &mut bytes,
                    )
                    .is_ok();
                if !ok {
                    prop.Anonymous.Anonymous.Flags = KSPROPERTY_TYPE_SET;
                    ok = ks
                        .KsProperty(
                            &prop,
                            std::mem::size_of::<KSIDENTIFIER>() as u32,
                            std::ptr::null_mut(),
                            0,
                            &mut bytes,
                        )
                        .is_ok();
                }
                if ok {
                    any_ok = true;
                }
            }
        }
        any_ok
    }
}

fn bt_ioctl_disconnect(address: u64) -> bool {
    if address == 0 {
        return false;
    }
    unsafe {
        let radio_params = BLUETOOTH_FIND_RADIO_PARAMS {
            dwSize: std::mem::size_of::<BLUETOOTH_FIND_RADIO_PARAMS>() as u32,
        };
        let mut h_radio = HANDLE::default();
        let Ok(h_find) = BluetoothFindFirstRadio(&radio_params, &mut h_radio) else {
            return false;
        };
        let mut any_ok = false;
        loop {
            if !h_radio.is_invalid() {
                let mut bytes: u32 = 0;
                if DeviceIoControl(
                    h_radio,
                    IOCTL_BTH_DISCONNECT_DEVICE,
                    Some(&address as *const u64 as *const c_void),
                    std::mem::size_of::<u64>() as u32,
                    None,
                    0,
                    Some(&mut bytes),
                    None,
                )
                .is_ok()
                {
                    any_ok = true;
                }
                let _ = CloseHandle(h_radio);
            }
            h_radio = HANDLE::default();
            if BluetoothFindNextRadio(h_find, &mut h_radio).is_err() {
                break;
            }
        }
        let _ = BluetoothFindRadioClose(h_find);
        any_ok
    }
}

fn bt_connect_fallback(address: u64) {
    if address == 0 {
        return;
    }
    if let Ok(op) = BluetoothDevice::FromBluetoothAddressAsync(address) {
        if let Ok(dev) = op.get() {
            if let Ok(svc_op) = dev.GetRfcommServicesWithCacheModeAsync(BluetoothCacheMode::Uncached)
            {
                let _ = svc_op.get();
            }
        }
    }
    unsafe {
        let radio_params = BLUETOOTH_FIND_RADIO_PARAMS {
            dwSize: std::mem::size_of::<BLUETOOTH_FIND_RADIO_PARAMS>() as u32,
        };
        let mut h_radio = HANDLE::default();
        let Ok(h_find) = BluetoothFindFirstRadio(&radio_params, &mut h_radio) else {
            return;
        };
        let mut info = BLUETOOTH_DEVICE_INFO {
            dwSize: std::mem::size_of::<BLUETOOTH_DEVICE_INFO>() as u32,
            ..Default::default()
        };
        info.Address.Anonymous.ullLong = address;
        if !h_radio.is_invalid() {
            let mut count: u32 = 0;
            let _ = BluetoothEnumerateInstalledServices(h_radio, &info, &mut count, None);
            if count > 0 && count <= 32 {
                let mut guids = vec![GUID::zeroed(); count as usize];
                if BluetoothEnumerateInstalledServices(
                    h_radio,
                    &info,
                    &mut count,
                    Some(guids.as_mut_ptr()),
                ) == 0
                {
                    for guid in guids.iter().take(count as usize) {
                        let _ = BluetoothSetServiceState(
                            h_radio,
                            &info,
                            guid,
                            BLUETOOTH_SERVICE_ENABLE,
                        );
                    }
                }
            }
            let _ = CloseHandle(h_radio);
        }
        let _ = BluetoothFindRadioClose(h_find);
    }
}

// ============================================================================
// Brightness (LCD IOCTL -> WMI root\WMI -> DXVA2 physical monitor)
// ============================================================================

const IOCTL_VIDEO_QUERY_DISPLAY_BRIGHTNESS: u32 = 0x0023_0498;
const IOCTL_VIDEO_SET_DISPLAY_BRIGHTNESS: u32 = 0x0023_049C;

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct DisplayBrightness {
    display_policy: u8,
    ac_brightness: u8,
    dc_brightness: u8,
}

fn lcd_read_brightness() -> Option<u8> {
    unsafe {
        let h = CreateFileW(
            w!(r"\\.\LCD"),
            0x8000_0000 | 0x4000_0000, // GENERIC_READ | GENERIC_WRITE
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            None,
        )
        .ok()?;
        let mut db = DisplayBrightness::default();
        let mut bytes: u32 = 0;
        let ok = DeviceIoControl(
            h,
            IOCTL_VIDEO_QUERY_DISPLAY_BRIGHTNESS,
            None,
            0,
            Some(&mut db as *mut DisplayBrightness as *mut c_void),
            std::mem::size_of::<DisplayBrightness>() as u32,
            Some(&mut bytes),
            None,
        )
        .is_ok();
        let _ = CloseHandle(h);
        if ok {
            let v = if db.display_policy == 2 {
                db.dc_brightness
            } else {
                db.ac_brightness
            };
            Some(v.min(100))
        } else {
            None
        }
    }
}

fn lcd_set_brightness(pct: u8) -> bool {
    unsafe {
        let Ok(h) = CreateFileW(
            w!(r"\\.\LCD"),
            0x8000_0000 | 0x4000_0000,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            None,
        ) else {
            return false;
        };
        let db = DisplayBrightness {
            display_policy: 3,
            ac_brightness: pct,
            dc_brightness: pct,
        };
        let mut bytes: u32 = 0;
        let ok = DeviceIoControl(
            h,
            IOCTL_VIDEO_SET_DISPLAY_BRIGHTNESS,
            Some(&db as *const DisplayBrightness as *const c_void),
            std::mem::size_of::<DisplayBrightness>() as u32,
            None,
            0,
            Some(&mut bytes),
            None,
        )
        .is_ok();
        let _ = CloseHandle(h);
        ok
    }
}

fn wmi_connect() -> Option<IWbemServices> {
    unsafe {
        let locator: IWbemLocator =
            CoCreateInstance(&WbemLocator, None, CLSCTX_INPROC_SERVER).ok()?;
        let svc = locator
            .ConnectServer(
                &BSTR::from(r"root\WMI"),
                &BSTR::default(),
                &BSTR::default(),
                &BSTR::default(),
                0,
                &BSTR::default(),
                None,
            )
            .ok()?;
        let _ = CoSetProxyBlanket(
            &svc,
            10, // RPC_C_AUTHN_WINNT
            0,  // RPC_C_AUTHZ_NONE
            None,
            RPC_C_AUTHN_LEVEL_CALL,
            RPC_C_IMP_LEVEL_IMPERSONATE,
            None,
            EOAC_NONE,
        );
        Some(svc)
    }
}

fn wmi_read_brightness() -> Option<(u8, String)> {
    let svc = wmi_connect()?;
    unsafe {
        let enumerator = svc
            .ExecQuery(
                &BSTR::from("WQL"),
                &BSTR::from("SELECT CurrentBrightness, InstanceName FROM WmiMonitorBrightness"),
                WBEM_FLAG_FORWARD_ONLY | WBEM_FLAG_RETURN_IMMEDIATELY,
                None,
            )
            .ok()?;
        let mut objs: [Option<IWbemClassObject>; 1] = [None];
        let mut returned: u32 = 0;
        if enumerator.Next(WBEM_INFINITE, &mut objs, &mut returned).is_err() || returned == 0 {
            return None;
        }
        let obj = objs[0].as_ref()?;
        let mut val = VARIANT::default();
        obj.Get(w!("CurrentBrightness"), 0, &mut val, None, None).ok()?;
        let pct = u16::try_from(&val).ok()?.min(100) as u8;
        let mut inst_val = VARIANT::default();
        let inst = if obj.Get(w!("InstanceName"), 0, &mut inst_val, None, None).is_ok() {
            BSTR::try_from(&inst_val).map(|b| b.to_string()).unwrap_or_default()
        } else {
            String::new()
        };
        Some((pct, inst))
    }
}

fn wmi_set_brightness(pct: u8) -> bool {
    let Some((_, inst_name)) = wmi_read_brightness() else {
        return false;
    };
    if inst_name.is_empty() {
        return false;
    }
    let Some(svc) = wmi_connect() else {
        return false;
    };
    unsafe {
        let mut class_obj: Option<IWbemClassObject> = None;
        if svc
            .GetObject(
                &BSTR::from("WmiMonitorBrightnessMethods"),
                Default::default(),
                None,
                Some(&mut class_obj),
                None,
            )
            .is_err()
        {
            return false;
        }
        let Some(cls) = class_obj else {
            return false;
        };
        let mut in_sig: Option<IWbemClassObject> = None;
        if cls
            .GetMethod(w!("WmiSetBrightness"), 0, &mut in_sig, std::ptr::null_mut())
            .is_err()
        {
            return false;
        }
        let Some(sig) = in_sig else {
            return false;
        };
        let Ok(in_inst) = sig.SpawnInstance(0) else {
            return false;
        };
        let timeout_var = VARIANT::from(0u32);
        let bright_var = VARIANT::from(pct);
        if in_inst.Put(w!("Timeout"), 0, &timeout_var, 0).is_err()
            || in_inst.Put(w!("Brightness"), 0, &bright_var, 0).is_err()
        {
            return false;
        }
        let obj_path = format!(
            "WmiMonitorBrightnessMethods.InstanceName='{}'",
            inst_name.replace('\'', "''")
        );
        svc.ExecMethod(
            &BSTR::from(obj_path),
            &BSTR::from("WmiSetBrightness"),
            Default::default(),
            None,
            &in_inst,
            None,
            None,
        )
        .is_ok()
    }
}

fn dxva_read_brightness() -> Option<u8> {
    unsafe {
        let hmon = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
        let mut count: u32 = 0;
        if GetNumberOfPhysicalMonitorsFromHMONITOR(hmon, &mut count).is_err() || count == 0 {
            return None;
        }
        let mut mons = vec![PHYSICAL_MONITOR::default(); count as usize];
        if GetPhysicalMonitorsFromHMONITOR(hmon, &mut mons).is_err() {
            return None;
        }
        let mut min = 0u32;
        let mut cur = 0u32;
        let mut max = 100u32;
        let ok = GetMonitorBrightness(mons[0].hPhysicalMonitor, &mut min, &mut cur, &mut max) != 0;
        let _ = DestroyPhysicalMonitors(&mons);
        if ok && max > min {
            let pct = (((cur.saturating_sub(min)) as f32 / (max - min) as f32) * 100.0)
                .round()
                .clamp(0.0, 100.0) as u8;
            Some(pct)
        } else {
            None
        }
    }
}

fn dxva_set_brightness(pct: u8) -> bool {
    unsafe {
        let hmon = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
        let mut count: u32 = 0;
        if GetNumberOfPhysicalMonitorsFromHMONITOR(hmon, &mut count).is_err() || count == 0 {
            return false;
        }
        let mut mons = vec![PHYSICAL_MONITOR::default(); count as usize];
        if GetPhysicalMonitorsFromHMONITOR(hmon, &mut mons).is_err() {
            return false;
        }
        let mut any_ok = false;
        for m in &mons {
            let mut min = 0u32;
            let mut cur = 0u32;
            let mut max = 100u32;
            if GetMonitorBrightness(m.hPhysicalMonitor, &mut min, &mut cur, &mut max) != 0
                && max > min
            {
                let target = min + (((max - min) as f32 * (pct as f32 / 100.0)).round() as u32);
                if SetMonitorBrightness(m.hPhysicalMonitor, target.clamp(min, max)) != 0 {
                    any_ok = true;
                }
            }
        }
        let _ = DestroyPhysicalMonitors(&mons);
        any_ok
    }
}

fn refresh_brightness() {
    let val = lcd_read_brightness()
        .or_else(|| wmi_read_brightness().map(|(v, _)| v))
        .or_else(dxva_read_brightness);
    if let Ok(mut s) = snap_arc().lock() {
        match val {
            Some(v) => {
                s.brightness_available = true;
                s.brightness = v;
            }
            None => {
                s.brightness_available = false;
            }
        }
    }
}

fn apply_brightness(pct: u8) {
    let _ = lcd_set_brightness(pct) || wmi_set_brightness(pct) || dxva_set_brightness(pct);
}

// ============================================================================
// Media Session (WinRT GlobalSystemMediaTransportControlsSessionManager)
// ============================================================================

const MAX_ART_DIM: u32 = 128;

fn friendly_media_source(aumid: &str) -> String {
    let trimmed = aumid.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let lower = trimmed.to_ascii_lowercase();
    let known: &[(&str, &str)] = &[
        ("spotify", "Spotify"),
        ("helium", "Helium"),
        ("chrome", "Chrome"),
        ("msedge", "Edge"),
        ("microsoftedge", "Edge"),
        ("firefox", "Firefox"),
        ("mozilla", "Firefox"),
        ("brave", "Brave"),
        ("opera", "Opera"),
        ("vivaldi", "Vivaldi"),
        ("vlc", "VLC"),
        ("zunemusic", "Media Player"),
        ("windowsmediaplayer", "Media Player"),
        ("media.player", "Media Player"),
        ("mediaplayer", "Media Player"),
        ("applemusic", "Apple Music"),
        ("apple.music", "Apple Music"),
        ("itunes", "iTunes"),
        ("tidal", "Tidal"),
        ("foobar2000", "foobar2000"),
        ("musicbee", "MusicBee"),
        ("aimp", "AIMP"),
        ("potplayer", "PotPlayer"),
        ("mpv", "mpv"),
        ("netflix", "Netflix"),
        ("youtube", "YouTube"),
        ("soundcloud", "SoundCloud"),
        ("discord", "Discord"),
        ("telegram", "Telegram"),
    ];
    for &(needle, label) in known {
        if lower.contains(needle) {
            return label.to_string();
        }
    }

    // Token match for short names like "Arc" to avoid matching substrings like "search"
    if lower
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|tok| tok == "arc")
    {
        return "Arc".to_string();
    }

    if let Some(entry) = crate::appindex::apps_snapshot()
        .into_iter()
        .find(|e| e.parsing.eq_ignore_ascii_case(trimmed))
    {
        let name = entry.name.trim();
        if !name.is_empty() {
            return name.to_string();
        }
    }

    let base = if let Some((pkg, app)) = trimmed.split_once('!') {
        let app_trim = app.trim();
        if !app_trim.is_empty() && !app_trim.eq_ignore_ascii_case("app") {
            app_trim
        } else {
            pkg.split('_').next().unwrap_or(pkg)
        }
    } else {
        trimmed
    };
    let no_ext = base
        .strip_suffix(".exe")
        .or_else(|| base.strip_suffix(".EXE"))
        .unwrap_or(base);
    let tail = no_ext
        .rsplit(['.', '\\', '/'])
        .find(|s| !s.is_empty() && !is_opaque_aumid_hash(s))
        .or_else(|| no_ext.rsplit(['.', '\\', '/']).find(|s| !s.is_empty()))
        .unwrap_or(no_ext)
        .trim();
    if tail.is_empty() {
        return String::new();
    }
    let mut chars = tail.chars();
    match chars.next() {
        Some(first) if first.is_ascii_lowercase() => {
            format!("{}{}", first.to_ascii_uppercase(), chars.as_str())
        }
        _ => tail.to_string(),
    }
}

fn is_opaque_aumid_hash(seg: &str) -> bool {
    seg.len() >= 16
        && seg
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
        && seg.bytes().any(|b| b.is_ascii_digit())
        && seg.bytes().any(|b| b.is_ascii_uppercase())
}

fn timeline_to_secs(start_100ns: i64, end_100ns: i64, pos_100ns: i64) -> (f64, f64) {
    const TICKS_PER_SEC: f64 = 10_000_000.0;
    let dur_ticks = (end_100ns as i128) - (start_100ns as i128);
    if dur_ticks <= 0 {
        return (0.0, 0.0);
    }
    let duration = dur_ticks as f64 / TICKS_PER_SEC;
    let pos_ticks = (pos_100ns as i128) - (start_100ns as i128);
    let position = (pos_ticks as f64 / TICKS_PER_SEC).clamp(0.0, duration);
    (position, duration)
}

fn secs_to_100ns(secs: f64) -> i64 {
    if !secs.is_finite() || secs <= 0.0 {
        return 0;
    }
    (secs * 10_000_000.0).round().clamp(0.0, i64::MAX as f64) as i64
}

fn compute_relative_seek_target(
    pos_secs: f64,
    dur_secs: f64,
    playing: bool,
    timeline_updated_ms: u64,
    now_ms: u64,
    delta_secs: f64,
) -> Option<f64> {
    if !dur_secs.is_finite() || dur_secs <= 0.0 {
        return None;
    }
    let mut live = if pos_secs.is_finite() {
        pos_secs.max(0.0)
    } else {
        0.0
    };
    if playing && timeline_updated_ms > 0 {
        live += now_ms.saturating_sub(timeline_updated_ms) as f64 / 1000.0;
    }
    live = live.clamp(0.0, dur_secs);
    Some((live + delta_secs).clamp(0.0, dur_secs))
}

fn fit_artwork_dims(src_w: u32, src_h: u32, max_dim: u32) -> Option<(u32, u32)> {
    if src_w == 0 || src_h == 0 || max_dim == 0 {
        return None;
    }
    if src_w <= max_dim && src_h <= max_dim {
        return Some((src_w, src_h));
    }
    if src_w >= src_h {
        let h = ((src_h as f64 * max_dim as f64) / src_w as f64).round() as u32;
        Some((max_dim, h.max(1).min(max_dim)))
    } else {
        let w = ((src_w as f64 * max_dim as f64) / src_h as f64).round() as u32;
        Some((w.max(1).min(max_dim), max_dim))
    }
}

fn extract_accent_rgb(premul_rgba: &[u8]) -> [u8; 3] {
    const BUCKETS: usize = 24;
    let mut bw = [0.0f64; BUCKETS];
    let mut br = [0.0f64; BUCKETS];
    let mut bg = [0.0f64; BUCKETS];
    let mut bb = [0.0f64; BUCKETS];
    let mut avg_r = 0.0f64;
    let mut avg_g = 0.0f64;
    let mut avg_b = 0.0f64;
    let mut avg_cnt = 0u64;

    for px in premul_rgba.chunks_exact(4) {
        let a = px[3];
        if a < 64 {
            continue;
        }
        let af = a as f64 / 255.0;
        let r = (px[0] as f64 / 255.0 / af).clamp(0.0, 1.0);
        let g = (px[1] as f64 / 255.0 / af).clamp(0.0, 1.0);
        let b = (px[2] as f64 / 255.0 / af).clamp(0.0, 1.0);
        avg_r += r;
        avg_g += g;
        avg_b += b;
        avg_cnt += 1;

        let max = r.max(g).max(b);
        let min = r.min(g).min(b);
        let delta = max - min;
        let lum = (max + min) * 0.5;
        let sat = if delta <= 1e-4 {
            0.0
        } else {
            delta / (1.0 - (2.0 * lum - 1.0).abs()).max(1e-4)
        };
        if max < 0.14 || min > 0.90 || sat < 0.22 {
            continue;
        }

        let hue = if (max - r).abs() <= 1e-6 {
            ((g - b) / delta).rem_euclid(6.0)
        } else if (max - g).abs() <= 1e-6 {
            ((b - r) / delta) + 2.0
        } else {
            ((r - g) / delta) + 4.0
        };
        let idx = ((hue / 6.0) * BUCKETS as f64).floor() as usize % BUCKETS;
        let weight = sat * sat * (0.35 + 0.65 * (1.0 - (lum - 0.5).abs() * 1.6).max(0.1));
        bw[idx] += weight;
        br[idx] += r * weight;
        bg[idx] += g * weight;
        bb[idx] += b * weight;
    }

    let mut best_idx = None;
    let mut best_w = 0.0f64;
    for (i, &w) in bw.iter().enumerate() {
        if w > best_w {
            best_w = w;
            best_idx = Some(i);
        }
    }

    if let Some(i) = best_idx {
        let w = bw[i];
        return [
            ((br[i] / w) * 255.0).round().clamp(0.0, 255.0) as u8,
            ((bg[i] / w) * 255.0).round().clamp(0.0, 255.0) as u8,
            ((bb[i] / w) * 255.0).round().clamp(0.0, 255.0) as u8,
        ];
    }
    if avg_cnt > 0 {
        let c = avg_cnt as f64;
        return [
            ((avg_r / c) * 255.0).round().clamp(0.0, 255.0) as u8,
            ((avg_g / c) * 255.0).round().clamp(0.0, 255.0) as u8,
            ((avg_b / c) * 255.0).round().clamp(0.0, 255.0) as u8,
        ];
    }
    [128, 128, 138]
}

fn decode_media_thumbnail(
    props: &GlobalSystemMediaTransportControlsSessionMediaProperties,
    art_gen: u64,
) -> Option<MediaArtwork> {
    let thumb_ref = props.Thumbnail().ok()?;
    let stream = thumb_ref.OpenReadAsync().ok()?.get().ok()?;
    let ras: IRandomAccessStream = stream.cast().ok()?;
    let decoder = BitmapDecoder::CreateAsync(&ras).ok()?.get().ok()?;
    let src_w = decoder.PixelWidth().ok()?;
    let src_h = decoder.PixelHeight().ok()?;
    let (out_w, out_h) = fit_artwork_dims(src_w, src_h, MAX_ART_DIM)?;
    let transform = BitmapTransform::new().ok()?;
    transform.SetScaledWidth(out_w).ok()?;
    transform.SetScaledHeight(out_h).ok()?;
    transform
        .SetInterpolationMode(BitmapInterpolationMode::Fant)
        .ok()?;
    let provider = decoder
        .GetPixelDataTransformedAsync(
            BitmapPixelFormat::Rgba8,
            BitmapAlphaMode::Premultiplied,
            &transform,
            ExifOrientationMode::RespectExifOrientation,
            ColorManagementMode::DoNotColorManage,
        )
        .ok()?
        .get()
        .ok()?;
    let pixels = provider.DetachPixelData().ok()?;
    let expected_len = (out_w as usize).checked_mul(out_h as usize)?.checked_mul(4)?;
    if pixels.len() != expected_len {
        return None;
    }
    let rgba = pixels.to_vec();
    let accent_rgb = extract_accent_rgb(&rgba);
    Some(MediaArtwork {
        width: out_w,
        height: out_h,
        rgba: Arc::new(rgba),
        accent_rgb,
        gen: art_gen,
    })
}

fn match_preferred_session(sessions: &[MediaSessionInfo], needle: &str) -> Option<usize> {
    let matches = |s: &MediaSessionInfo| {
        s.app_id.eq_ignore_ascii_case(needle) || s.name.eq_ignore_ascii_case(needle)
    };
    sessions
        .iter()
        .position(|s| matches(s) && s.playing)
        .or_else(|| sessions.iter().position(|s| matches(s) && s.is_current))
        .or_else(|| sessions.iter().position(matches))
}

fn select_media_session_index(
    sessions: &[MediaSessionInfo],
    selected_source: Option<&str>,
    preferred_player: &str,
    include_other_players: bool,
) -> Option<usize> {
    if sessions.is_empty() {
        return None;
    }
    if let Some(sel) = selected_source.map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(idx) = sessions
            .iter()
            .position(|s| s.app_id.eq_ignore_ascii_case(sel))
        {
            return Some(idx);
        }
    }
    let pref = preferred_player.trim();
    if !pref.is_empty() {
        if let Some(idx) = match_preferred_session(sessions, pref) {
            return Some(idx);
        }
        if !include_other_players {
            return None;
        }
    }
    sessions
        .iter()
        .position(|s| s.is_current)
        .or_else(|| sessions.iter().position(|s| s.playing))
}

fn session_is_playing(session: &GlobalSystemMediaTransportControlsSession) -> bool {
    session
        .GetPlaybackInfo()
        .and_then(|pi| pi.PlaybackStatus())
        .map(|st| st == GlobalSystemMediaTransportControlsSessionPlaybackStatus::Playing)
        .unwrap_or(false)
}

fn session_shuffle_active(session: &GlobalSystemMediaTransportControlsSession) -> Option<bool> {
    session
        .GetPlaybackInfo()
        .ok()
        .and_then(|pi| pi.IsShuffleActive().ok())
        .and_then(|r| r.Value().ok())
}

fn enumerate_smtc_sessions(
    mgr: &GlobalSystemMediaTransportControlsSessionManager,
    fetch_media_props: bool,
) -> Vec<(
    GlobalSystemMediaTransportControlsSession,
    MediaSessionInfo,
    Option<GlobalSystemMediaTransportControlsSessionMediaProperties>,
)> {
    let current = mgr.GetCurrentSession().ok();
    let current_raw = current.as_ref().map(|s| s.as_raw());
    let current_aumid = current
        .as_ref()
        .and_then(|s| s.SourceAppUserModelId().ok())
        .map(|h| h.to_string());

    let mut raw_sessions = Vec::new();
    if let Ok(list) = mgr.GetSessions() {
        let count = list.Size().unwrap_or(0);
        raw_sessions.reserve(count as usize);
        for i in 0..count {
            if let Ok(s) = list.GetAt(i) {
                raw_sessions.push(s);
            }
        }
    }
    if raw_sessions.is_empty() {
        if let Some(cur) = current.clone() {
            raw_sessions.push(cur);
        }
    }

    let mut out = Vec::with_capacity(raw_sessions.len());
    let mut matched_current = false;
    for session in raw_sessions {
        let app_id = session
            .SourceAppUserModelId()
            .map(|h| h.to_string())
            .unwrap_or_default();
        let name = friendly_media_source(&app_id);
        let playing = session_is_playing(&session);
        let is_current = current_raw == Some(session.as_raw());
        if is_current {
            matched_current = true;
        }
        let (title, artist, props_opt) = if fetch_media_props {
            let props = session
                .TryGetMediaPropertiesAsync()
                .ok()
                .and_then(|op| op.get().ok());
            let title = props
                .as_ref()
                .and_then(|p| p.Title().ok())
                .map(|h| h.to_string())
                .unwrap_or_default();
            let artist = props
                .as_ref()
                .and_then(|p| p.Artist().ok())
                .map(|h| h.to_string())
                .unwrap_or_default();
            (title, artist, props)
        } else {
            (String::new(), String::new(), None)
        };
        out.push((
            session,
            MediaSessionInfo {
                app_id,
                name,
                title,
                artist,
                playing,
                is_current,
            },
            props_opt,
        ));
    }

    if !matched_current {
        if let Some(cur_id) = current_aumid.as_deref().filter(|s| !s.is_empty()) {
            if let Some((_, info, _)) = out
                .iter_mut()
                .find(|(_, info, _)| info.app_id.eq_ignore_ascii_case(cur_id))
            {
                info.is_current = true;
            }
        }
    }
    out
}

// Re-decode on MediaPropertiesChanged so late-arriving thumbnails replace browser placeholder icons.
fn resolve_media_art<F>(
    cached_key: &mut Option<(String, String, String)>,
    cached_art: &mut Option<MediaArtwork>,
    art_gen: &mut u64,
    key: (String, String, String),
    force_refresh: bool,
    decode: F,
) -> Option<MediaArtwork>
where
    F: FnOnce(u64) -> Option<MediaArtwork>,
{
    let same_key = cached_key.as_ref() == Some(&key);
    if same_key && !force_refresh && cached_art.is_some() {
        return cached_art.clone();
    }
    let decoded = decode(*art_gen + 1);
    let art = match (decoded, cached_art.as_ref()) {
        (Some(next), Some(prev))
            if same_key
                && next.width == prev.width
                && next.height == prev.height
                && next.rgba == prev.rgba =>
        {
            Some(prev.clone())
        }
        (Some(next), _) => {
            *art_gen = next.gen;
            Some(next)
        }
        (None, _) => None,
    };
    *cached_key = Some(key);
    *cached_art = art.clone();
    art
}

struct MediaWatcher {
    mgr: Option<GlobalSystemMediaTransportControlsSessionManager>,
    mgr_token: Option<EventRegistrationToken>,
    session: Option<GlobalSystemMediaTransportControlsSession>,
    props_token: Option<EventRegistrationToken>,
    playback_token: Option<EventRegistrationToken>,
    timeline_token: Option<EventRegistrationToken>,
    tx: Arc<Mutex<Sender<Cmd>>>,
    props_dirty: Arc<AtomicBool>,
    art_key: Option<(String, String, String)>,
    art_cache: Option<MediaArtwork>,
    art_gen: u64,
}

impl MediaWatcher {
    fn new(tx: Sender<Cmd>) -> Self {
        Self {
            mgr: None,
            mgr_token: None,
            session: None,
            props_token: None,
            playback_token: None,
            timeline_token: None,
            tx: Arc::new(Mutex::new(tx)),
            props_dirty: Arc::new(AtomicBool::new(false)),
            art_key: None,
            art_cache: None,
            art_gen: 0,
        }
    }

    fn send_refresh(tx: &Arc<Mutex<Sender<Cmd>>>) {
        if let Ok(g) = tx.lock() {
            let _ = g.send(Cmd::RefreshMedia);
        }
    }

    fn ensure_manager(&mut self) {
        if self.mgr.is_some() {
            return;
        }
        let Ok(op) = GlobalSystemMediaTransportControlsSessionManager::RequestAsync() else {
            return;
        };
        let Ok(mgr) = op.get() else {
            return;
        };
        let tx = Arc::clone(&self.tx);
        let dirty = Arc::clone(&self.props_dirty);
        let handler = TypedEventHandler::new(move |_, _| {
            dirty.store(true, Ordering::Release);
            Self::send_refresh(&tx);
            Ok(())
        });
        if let Ok(tok) = mgr.CurrentSessionChanged(&handler) {
            self.mgr_token = Some(tok);
        }
        self.mgr = Some(mgr);
    }

    fn detach_session(&mut self) {
        if let Some(session) = self.session.take() {
            if let Some(tok) = self.props_token.take() {
                let _ = session.RemoveMediaPropertiesChanged(tok);
            }
            if let Some(tok) = self.playback_token.take() {
                let _ = session.RemovePlaybackInfoChanged(tok);
            }
            if let Some(tok) = self.timeline_token.take() {
                let _ = session.RemoveTimelinePropertiesChanged(tok);
            }
        }
    }

    fn detach_all(&mut self) {
        self.detach_session();
        if let Some(mgr) = self.mgr.take() {
            if let Some(tok) = self.mgr_token.take() {
                let _ = mgr.RemoveCurrentSessionChanged(tok);
            }
        }
    }

    fn sync_session(&mut self, next: Option<GlobalSystemMediaTransportControlsSession>) {
        let same = match (&self.session, &next) {
            (Some(a), Some(b)) => a.as_raw() == b.as_raw(),
            (None, None) => true,
            _ => false,
        };
        if same {
            return;
        }
        self.detach_session();
        if let Some(session) = next {
            let tx_p = Arc::clone(&self.tx);
            let dirty = Arc::clone(&self.props_dirty);
            let h_props = TypedEventHandler::new(move |_, _| {
                dirty.store(true, Ordering::Release);
                Self::send_refresh(&tx_p);
                Ok(())
            });
            if let Ok(tok) = session.MediaPropertiesChanged(&h_props) {
                self.props_token = Some(tok);
            }

            let tx_pb = Arc::clone(&self.tx);
            let h_pb = TypedEventHandler::new(move |_, _| {
                Self::send_refresh(&tx_pb);
                Ok(())
            });
            if let Ok(tok) = session.PlaybackInfoChanged(&h_pb) {
                self.playback_token = Some(tok);
            }

            let tx_tl = Arc::clone(&self.tx);
            let h_tl = TypedEventHandler::new(move |_, _| {
                Self::send_refresh(&tx_tl);
                Ok(())
            });
            if let Ok(tok) = session.TimelinePropertiesChanged(&h_tl) {
                self.timeline_token = Some(tok);
            }

            self.session = Some(session);
        }
    }

    fn resolve_selected_session(&mut self) -> Option<GlobalSystemMediaTransportControlsSession> {
        self.ensure_manager();
        let prefs = read_media_prefs();
        let mgr = self.mgr.as_ref()?;
        let entries = enumerate_smtc_sessions(mgr, false);
        let infos: Vec<MediaSessionInfo> = entries.iter().map(|(_, info, _)| info.clone()).collect();
        let idx = select_media_session_index(
            &infos,
            prefs.selected_source.as_deref(),
            &prefs.preferred_player,
            prefs.include_other_players,
        );
        let next_session = idx.map(|i| entries[i].0.clone());
        self.sync_session(next_session);
        self.session.clone()
    }

    fn refresh(&mut self) {
        let props_dirty = self.props_dirty.swap(false, Ordering::AcqRel);
        self.ensure_manager();
        let prefs = read_media_prefs();
        let entries = self
            .mgr
            .as_ref()
            .map(|m| enumerate_smtc_sessions(m, true))
            .unwrap_or_default();
        let session_infos: Vec<MediaSessionInfo> =
            entries.iter().map(|(_, info, _)| info.clone()).collect();
        let selected_idx = select_media_session_index(
            &session_infos,
            prefs.selected_source.as_deref(),
            &prefs.preferred_player,
            prefs.include_other_players,
        );

        let next_session = selected_idx.map(|i| entries[i].0.clone());
        let selected_props = selected_idx.and_then(|i| entries[i].2.clone());
        let selected_info = selected_idx.map(|i| entries[i].1.clone());
        self.sync_session(next_session);

        let now_ms = unsafe { GetTickCount64() };
        let smtc_playing = selected_info.as_ref().is_some_and(|i| i.playing);
        if !smtc_playing {
            if let Some(dm) = crate::notch_tools::detect_desktop_player_media() {
                if dm.playing || selected_info.is_none() {
                    self.art_key = None;
                    self.art_cache = None;
                    if let Ok(mut s) = snap_arc().lock() {
                        s.media_available = true;
                        s.media_title = dm.title;
                        s.media_artist = dm.source.to_string();
                        s.media_album.clear();
                        s.media_source = dm.source.to_string();
                        s.media_source_exe = dm.exe_path;
                        s.media_is_fallback = true;
                        s.media_art = None;
                        s.media_position_secs = 0.0;
                        s.media_duration_secs = 0.0;
                        s.media_timeline_updated_ms = now_ms;
                        s.media_playing = dm.playing;
                        s.media_sessions = session_infos;
                        s.media_selected_source = prefs.selected_source;
                        s.media_shuffle = None;
                    }
                    return;
                }
            }
        }

        let (Some(session), Some(info)) = (self.session.as_ref(), selected_info) else {
            self.art_key = None;
            self.art_cache = None;
            if let Ok(mut s) = snap_arc().lock() {
                s.media_available = false;
                s.media_title.clear();
                s.media_artist.clear();
                s.media_album.clear();
                s.media_source.clear();
                s.media_source_exe.clear();
                s.media_is_fallback = false;
                s.media_art = None;
                s.media_position_secs = 0.0;
                s.media_duration_secs = 0.0;
                s.media_timeline_updated_ms = now_ms;
                s.media_playing = false;
                s.media_sessions = session_infos;
                s.media_selected_source = prefs.selected_source;
                s.media_shuffle = None;
            }
            return;
        };

        let source = info.name;
        let title = info.title;
        let artist = info.artist;
        let album = selected_props
            .as_ref()
            .and_then(|p| p.AlbumTitle().ok())
            .map(|h| h.to_string())
            .unwrap_or_default();

        let key = (title.clone(), artist.clone(), album.clone());
        let art = resolve_media_art(
            &mut self.art_key,
            &mut self.art_cache,
            &mut self.art_gen,
            key,
            props_dirty,
            |next_gen| {
                selected_props
                    .as_ref()
                    .and_then(|p| decode_media_thumbnail(p, next_gen))
            },
        );

        let playing = info.playing;
        let shuffle = session_shuffle_active(session);

        let (pos_secs, dur_secs) = session
            .GetTimelineProperties()
            .ok()
            .and_then(|tl| {
                let start = tl.StartTime().ok()?.Duration;
                let end = tl.EndTime().ok()?.Duration;
                let pos = tl.Position().ok()?.Duration;
                Some(timeline_to_secs(start, end, pos))
            })
            .unwrap_or((0.0, 0.0));

        if let Ok(mut s) = snap_arc().lock() {
            s.media_available = !title.is_empty() || !artist.is_empty();
            s.media_title = title;
            s.media_artist = artist;
            s.media_album = album;
            s.media_source = source;
            s.media_source_exe.clear();
            s.media_is_fallback = false;
            s.media_art = art;
            s.media_position_secs = pos_secs;
            s.media_duration_secs = dur_secs;
            s.media_timeline_updated_ms = now_ms;
            s.media_playing = playing;
            s.media_sessions = session_infos;
            s.media_selected_source = prefs.selected_source;
            s.media_shuffle = shuffle;
        }
    }

    fn seek_session(
        session: &GlobalSystemMediaTransportControlsSession,
        position_secs: f64,
    ) -> bool {
        let target_ticks = secs_to_100ns(position_secs);
        let start_ticks = session
            .GetTimelineProperties()
            .and_then(|tl| tl.StartTime())
            .map(|t| t.Duration)
            .unwrap_or(0);
        let req_ticks = if start_ticks > 0 {
            start_ticks.saturating_add(target_ticks)
        } else {
            target_ticks
        };
        session
            .TryChangePlaybackPositionAsync(req_ticks)
            .ok()
            .and_then(|op| op.get().ok())
            .unwrap_or(false)
    }

    fn seek(&mut self, position_secs: f64) {
        let Some(session) = self.resolve_selected_session() else {
            return;
        };
        let _ = Self::seek_session(&session, position_secs);
    }

    fn seek_relative(
        &self,
        session: &GlobalSystemMediaTransportControlsSession,
        delta_secs: f64,
    ) -> bool {
        let now_ms = unsafe { GetTickCount64() };
        let (mut pos, mut dur, playing, updated_ms) = snap_arc()
            .lock()
            .map(|s| {
                (
                    s.media_position_secs,
                    s.media_duration_secs,
                    s.media_playing,
                    s.media_timeline_updated_ms,
                )
            })
            .unwrap_or((0.0, 0.0, false, 0));
        if !dur.is_finite() || dur <= 0.0 {
            if let Some((tp, td)) = session.GetTimelineProperties().ok().and_then(|tl| {
                let start = tl.StartTime().ok()?.Duration;
                let end = tl.EndTime().ok()?.Duration;
                let p = tl.Position().ok()?.Duration;
                Some(timeline_to_secs(start, end, p))
            }) {
                pos = tp;
                dur = td;
            }
        }
        let Some(target) =
            compute_relative_seek_target(pos, dur, playing, updated_ms, now_ms, delta_secs)
        else {
            return false;
        };
        if Self::seek_session(session, target) {
            if let Ok(mut s) = snap_arc().lock() {
                s.media_position_secs = target;
                s.media_timeline_updated_ms = now_ms;
            }
            true
        } else {
            false
        }
    }

    fn toggle_shuffle(&mut self) {
        let Some(session) = self.resolve_selected_session() else {
            return;
        };
        let cur_shuffle = session_shuffle_active(&session).unwrap_or(false);
        if let Ok(op) = session.TryChangeShuffleActiveAsync(!cur_shuffle) {
            let _ = op.get();
        }
    }

    fn perform_action(&mut self, action: MediaAction) {
        let is_fallback = snap_arc()
            .lock()
            .map(|s| s.media_is_fallback)
            .unwrap_or(false);
        let handled = if is_fallback {
            false
        } else {
            self.resolve_selected_session()
                .map(|session| {
                    let controls = session.GetPlaybackInfo().ok().and_then(|pi| pi.Controls().ok());
                    match action {
                        MediaAction::PlayPause => session
                            .TryTogglePlayPauseAsync()
                            .ok()
                            .and_then(|op| op.get().ok())
                            .unwrap_or(false),
                        MediaAction::Prev => {
                            let prev_enabled = controls
                                .as_ref()
                                .and_then(|c| c.IsPreviousEnabled().ok())
                                .unwrap_or(true);
                            let skipped = prev_enabled
                                && session
                                    .TrySkipPreviousAsync()
                                    .ok()
                                    .and_then(|op| op.get().ok())
                                    .unwrap_or(false);
                            skipped || self.seek_relative(&session, -10.0)
                        }
                        MediaAction::Next => {
                            let next_enabled = controls
                                .as_ref()
                                .and_then(|c| c.IsNextEnabled().ok())
                                .unwrap_or(true);
                            let skipped = next_enabled
                                && session
                                    .TrySkipNextAsync()
                                    .ok()
                                    .and_then(|op| op.get().ok())
                                    .unwrap_or(false);
                            skipped || self.seek_relative(&session, 10.0)
                        }
                    }
                })
                .unwrap_or(false)
        };

        if !handled {
            let vk = match action {
                MediaAction::Prev => VK_MEDIA_PREV_TRACK,
                MediaAction::PlayPause => VK_MEDIA_PLAY_PAUSE,
                MediaAction::Next => VK_MEDIA_NEXT_TRACK,
            };
            send_media_key(vk);
        }
    }
}

impl Drop for MediaWatcher {
    fn drop(&mut self) {
        self.detach_all();
    }
}

fn send_media_key(vk: VIRTUAL_KEY) {
    let inputs = [
        INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: vk,
                    wScan: 0,
                    dwFlags: Default::default(),
                    time: 0,
                    dwExtraInfo: INJECT_MAGIC,
                },
            },
        },
        INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: vk,
                    wScan: 0,
                    dwFlags: KEYEVENTF_KEYUP,
                    time: 0,
                    dwExtraInfo: INJECT_MAGIC,
                },
            },
        },
    ];
    unsafe {
        SendInput(&inputs, std::mem::size_of::<INPUT>() as i32);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::NetworkManagement::WiFi::wlan_interface_state_disconnected;

    #[test]
    fn normalize_profile_bss_type_handles_zero_and_preserves_valid_values() {
        assert_eq!(
            normalize_profile_bss_type(DOT11_BSS_TYPE(0)),
            dot11_BSS_type_infrastructure
        );
        assert_eq!(
            normalize_profile_bss_type(dot11_BSS_type_infrastructure),
            dot11_BSS_type_infrastructure
        );
        assert_eq!(
            normalize_profile_bss_type(dot11_BSS_type_independent),
            dot11_BSS_type_independent
        );
        assert_eq!(
            normalize_profile_bss_type(dot11_BSS_type_any),
            dot11_BSS_type_any
        );
    }

    #[test]
    fn normalize_discovery_bss_type_avoids_zero_and_any() {
        assert_eq!(
            normalize_discovery_bss_type(DOT11_BSS_TYPE(0)),
            dot11_BSS_type_infrastructure
        );
        assert_eq!(
            normalize_discovery_bss_type(dot11_BSS_type_any),
            dot11_BSS_type_infrastructure
        );
        assert_eq!(
            normalize_discovery_bss_type(dot11_BSS_type_infrastructure),
            dot11_BSS_type_infrastructure
        );
        assert_eq!(
            normalize_discovery_bss_type(dot11_BSS_type_independent),
            dot11_BSS_type_independent
        );
    }

    #[test]
    fn pick_wifi_interface_index_prefers_connected_then_ready() {
        assert_eq!(pick_wifi_interface_index(&[]), None);
        assert_eq!(
            pick_wifi_interface_index(&[
                wlan_interface_state_disconnected,
                wlan_interface_state_connected,
            ]),
            Some(1)
        );
        assert_eq!(
            pick_wifi_interface_index(&[
                wlan_interface_state_not_ready,
                wlan_interface_state_disconnected,
            ]),
            Some(1)
        );
        assert_eq!(
            pick_wifi_interface_index(&[
                wlan_interface_state_not_ready,
                wlan_interface_state_not_ready,
            ]),
            Some(0)
        );
    }

    #[test]
    fn extract_wide_z_handles_empty_null_terminated_and_full_buffers() {
        assert_eq!(extract_wide_z(&[]), None);
        assert_eq!(extract_wide_z(&[0, 65, 66]), None);
        assert_eq!(
            extract_wide_z(&[b'o' as u16, b'h' as u16, 0, b'x' as u16]),
            Some(vec![b'o' as u16, b'h' as u16, 0])
        );
        assert_eq!(
            extract_wide_z(&[b'a' as u16, b'b' as u16]),
            Some(vec![b'a' as u16, b'b' as u16, 0])
        );
    }

    #[test]
    fn battery_temperature_parses_tenths_kelvin() {
        assert_eq!(parse_temperature_dk(0), None);
        assert_eq!(parse_temperature_dk(2431), None);
        assert_eq!(parse_temperature_dk(3833), None);
        let c = parse_temperature_dk(2959).expect("22.75 C");
        assert!((c - 22.75).abs() < 0.01);
    }

    #[test]
    fn battery_manufacture_date_validates_bounds() {
        assert_eq!(
            parse_manufacture_date(BATTERY_MANUFACTURE_DATE {
                Day: 0,
                Month: 9,
                Year: 2021,
            }),
            None
        );
        assert_eq!(
            parse_manufacture_date(BATTERY_MANUFACTURE_DATE {
                Day: 20,
                Month: 9,
                Year: 2021,
            }),
            Some((2021, 9, 20))
        );
    }

    #[test]
    fn battery_rate_normalizes_unknown_and_acpi_sign_quirk() {
        assert_eq!(normalize_rate_mw(BATTERY_UNKNOWN_RATE as i32, 0), None);
        assert_eq!(normalize_rate_mw(600_000, BATTERY_CHARGING), None);
        assert_eq!(normalize_rate_mw(14_500, BATTERY_CHARGING), Some(14_500));
        assert_eq!(normalize_rate_mw(-14_500, BATTERY_CHARGING), Some(14_500));
        assert_eq!(normalize_rate_mw(12_300, BATTERY_DISCHARGING), Some(-12_300));
        assert_eq!(normalize_rate_mw(-12_300, BATTERY_DISCHARGING), Some(-12_300));
        assert_eq!(normalize_rate_mw(0, 0), Some(0));
    }

    #[test]
    fn battery_health_and_charge_percentages_compute_cleanly() {
        assert!((compute_health_pct(Some(5111), Some(6075)).unwrap() - 84.13169).abs() < 0.05);
        assert_eq!(compute_health_pct(Some(0), Some(6075)), None);
        assert_eq!(compute_health_pct(Some(10_000), Some(5_000)), None);
        assert!((compute_charge_pct(Some(3596), Some(5111)).unwrap() - 70.358).abs() < 0.05);
        assert_eq!(compute_charge_pct(Some(6000), Some(5000)), None);
        assert_eq!(compute_charge_pct(Some(5150), Some(5000)), Some(100.0));
    }

    #[test]
    fn battery_status_label_thresholds() {
        let mut d = BatteryDetails::default();
        assert_eq!(d.status_label(), "Good");
        d.health_pct = Some(84.1);
        assert_eq!(d.status_label(), "Good");
        d.health_pct = Some(72.0);
        assert_eq!(d.status_label(), "Fair");
        d.health_pct = Some(55.0);
        assert_eq!(d.status_label(), "Poor");
        d.critical = true;
        assert_eq!(d.status_label(), "Critical");
    }

    #[test]
    fn read_battery_details_does_not_panic() {
        let d = read_battery_details();
        println!("Live battery details: {d:?}");
    }

    #[test]
    fn wifi_security_classification_and_merge() {
        assert_eq!(
            classify_wifi_security(false, DOT11_AUTH_ALGO_80211_OPEN, DOT11_CIPHER_ALGO_CCMP),
            WifiSecurity::Open
        );
        assert_eq!(
            classify_wifi_security(true, DOT11_AUTH_ALGO_OWE, DOT11_CIPHER_ALGO_CCMP),
            WifiSecurity::Open
        );
        assert_eq!(
            classify_wifi_security(true, DOT11_AUTH_ALGO_WPA3_SAE, DOT11_CIPHER_ALGO_TKIP),
            WifiSecurity::Personal {
                auth: WifiAuthKind::Wpa3Sae,
                cipher: WifiCipherKind::Aes,
            }
        );
        assert_eq!(
            classify_wifi_security(true, DOT11_AUTH_ALGO_RSNA_PSK, DOT11_CIPHER_ALGO_CCMP),
            WifiSecurity::Personal {
                auth: WifiAuthKind::Wpa2Psk,
                cipher: WifiCipherKind::Aes,
            }
        );
        assert_eq!(
            classify_wifi_security(true, DOT11_AUTH_ALGO_WPA_PSK, DOT11_CIPHER_ALGO_TKIP),
            WifiSecurity::Personal {
                auth: WifiAuthKind::WpaPsk,
                cipher: WifiCipherKind::Tkip,
            }
        );
        assert_eq!(
            classify_wifi_security(true, DOT11_AUTH_ALGO_RSNA, DOT11_CIPHER_ALGO_CCMP),
            WifiSecurity::Enterprise
        );
        assert_eq!(
            classify_wifi_security(true, DOT11_AUTH_ALGO_WPA3_ENT, DOT11_CIPHER_ALGO_GCMP_256),
            WifiSecurity::Enterprise
        );

        let merged = merge_wifi_security(
            WifiSecurity::Personal {
                auth: WifiAuthKind::Wpa2Psk,
                cipher: WifiCipherKind::Tkip,
            },
            WifiSecurity::Personal {
                auth: WifiAuthKind::Wpa3Sae,
                cipher: WifiCipherKind::Aes,
            },
        );
        assert_eq!(
            merged,
            WifiSecurity::Personal {
                auth: WifiAuthKind::Wpa3Sae,
                cipher: WifiCipherKind::Aes,
            }
        );
        assert_eq!(
            merge_wifi_security(
                WifiSecurity::Open,
                WifiSecurity::Personal {
                    auth: WifiAuthKind::Wpa2Psk,
                    cipher: WifiCipherKind::Aes,
                }
            ),
            WifiSecurity::Personal {
                auth: WifiAuthKind::Wpa2Psk,
                cipher: WifiCipherKind::Aes,
            }
        );
        assert_eq!(
            merge_wifi_security(WifiSecurity::Open, WifiSecurity::Enterprise),
            WifiSecurity::Enterprise
        );
    }

    #[test]
    fn wifi_passphrase_validation_and_xml_generation() {
        assert!(validate_wifi_passphrase("short").is_err());
        assert!(validate_wifi_passphrase("12345678").is_ok());
        assert!(validate_wifi_passphrase(&"a".repeat(63)).is_ok());
        assert!(validate_wifi_passphrase(&"a".repeat(64)).is_err());

        assert_eq!(xml_escape(r#"A&B<C>"D'E"#), "A&amp;B&lt;C&gt;&quot;D&apos;E");
        assert_eq!(ssid_to_hex("Home"), "486F6D65");

        let xml_wpa2 = build_wlan_profile_xml(
            "Cafe & Co",
            "p<a&s\"s'w>d",
            WifiAuthKind::Wpa2Psk,
            WifiCipherKind::Aes,
        );
        assert!(xml_wpa2.contains("<name>Cafe &amp; Co</name>"));
        assert!(xml_wpa2.contains("<hex>43616665202620436F</hex>"));
        assert!(xml_wpa2.contains("<authentication>WPA2PSK</authentication>"));
        assert!(xml_wpa2.contains("<encryption>AES</encryption>"));
        assert!(xml_wpa2.contains("<useOneX>false</useOneX>"));
        assert!(xml_wpa2.contains("<keyMaterial>p&lt;a&amp;s&quot;s&apos;w&gt;d</keyMaterial>"));

        let xml_wpa3 = build_wlan_profile_xml(
            "Home6G",
            "correcthorse",
            WifiAuthKind::Wpa3Sae,
            WifiCipherKind::Aes,
        );
        assert!(xml_wpa3.contains("<authentication>WPA3SAE</authentication>"));

        let xml_tkip = build_wlan_profile_xml(
            "Legacy",
            "12345678",
            WifiAuthKind::WpaPsk,
            WifiCipherKind::Tkip,
        );
        assert!(xml_tkip.contains("<authentication>WPAPSK</authentication>"));
        assert!(xml_tkip.contains("<encryption>TKIP</encryption>"));
    }

    #[test]
    fn bt_topology_matching_by_mac_and_name() {
        assert!(bt_topology_matches_device(
            r"{2}.\\?\bthhenum#dev_aabbccddeeff#8&1234",
            "Speakers",
            0x0000_AABB_CCDD_EEFF,
            "My Buds"
        ));
        assert!(bt_topology_matches_device(
            r"{2}.\\?\other#device",
            "WH-1000XM5 Hands-Free AG",
            0x0000_1122_3344_5566,
            "WH-1000XM5"
        ));
        assert!(!bt_topology_matches_device(
            r"{2}.\\?\hdaudio#func_01",
            "Realtek Speakers",
            0x0000_AABB_CCDD_EEFF,
            "WH-1000XM5"
        ));
    }

    #[test]
    fn friendly_media_source_maps_known_and_fallback_apps() {
        assert_eq!(friendly_media_source(""), "");
        assert_eq!(
            friendly_media_source("SpotifyAB.SpotifyMusic_zpdnekdrzrea0!Spotify"),
            "Spotify"
        );
        assert_eq!(friendly_media_source("Spotify.exe"), "Spotify");
        assert_eq!(friendly_media_source("Chrome"), "Chrome");
        assert_eq!(friendly_media_source("MSEdge"), "Edge");
        assert_eq!(
            friendly_media_source("Microsoft.ZuneMusic_8wekyb3d8bbwe!Microsoft.ZuneMusic"),
            "Media Player"
        );
        assert_eq!(friendly_media_source("308046B0AF4A39CB"), "308046B0AF4A39CB");
        assert_eq!(friendly_media_source("vlc.exe"), "VLC");
        assert_eq!(friendly_media_source("TheBrowserCompany.Arc_ttt1ap7aakyb4!App"), "Arc");
        assert_eq!(friendly_media_source("Microsoft.Search!App"), "Search");
        assert_eq!(friendly_media_source("com.example.myplayer.exe"), "Myplayer");
        assert_eq!(
            friendly_media_source("Helium.FSE4INAFOYZ63RQ5YC446OHOTU"),
            "Helium"
        );
        assert_eq!(
            friendly_media_source("Thorium.FSE4INAFOYZ63RQ5YC446OHOTU"),
            "Thorium"
        );
    }

    #[test]
    fn compute_relative_seek_target_cases() {
        // Playing: live pos = 100 + 5 = 105, +10 = 115
        assert_eq!(
            compute_relative_seek_target(100.0, 200.0, true, 1_000, 6_000, 10.0),
            Some(115.0)
        );
        // Paused: ignores elapsed time
        assert_eq!(
            compute_relative_seek_target(100.0, 200.0, false, 1_000, 6_000, -10.0),
            Some(90.0)
        );
        // Clamps to 0.0 and dur
        assert_eq!(
            compute_relative_seek_target(4.0, 200.0, false, 0, 0, -10.0),
            Some(0.0)
        );
        assert_eq!(
            compute_relative_seek_target(195.0, 200.0, false, 0, 0, 10.0),
            Some(200.0)
        );
        // Zero/NaN duration returns None
        assert_eq!(compute_relative_seek_target(10.0, 0.0, true, 0, 5_000, 10.0), None);
        assert_eq!(compute_relative_seek_target(10.0, f64::NAN, true, 0, 5_000, 10.0), None);
    }

    #[test]
    fn timeline_conversion_handles_normal_offset_and_bounds() {
        assert_eq!(timeline_to_secs(0, 0, 0), (0.0, 0.0));
        assert_eq!(timeline_to_secs(100, 50, 75), (0.0, 0.0));
        let (pos, dur) = timeline_to_secs(0, 180 * 10_000_000, 45 * 10_000_000);
        assert!((dur - 180.0).abs() < 1e-6);
        assert!((pos - 45.0).abs() < 1e-6);
        let (pos_off, dur_off) =
            timeline_to_secs(10 * 10_000_000, 110 * 10_000_000, 35 * 10_000_000);
        assert!((dur_off - 100.0).abs() < 1e-6);
        assert!((pos_off - 25.0).abs() < 1e-6);
        let (pos_clamp, _) = timeline_to_secs(0, 50 * 10_000_000, 999 * 10_000_000);
        assert!((pos_clamp - 50.0).abs() < 1e-6);
        let (pos_neg, _) = timeline_to_secs(10 * 10_000_000, 60 * 10_000_000, 0);
        assert_eq!(pos_neg, 0.0);

        assert_eq!(secs_to_100ns(-5.0), 0);
        assert_eq!(secs_to_100ns(f64::NAN), 0);
        assert_eq!(secs_to_100ns(12.5), 125_000_000);
    }

    #[test]
    fn extract_accent_rgb_prefers_vibrant_and_falls_back() {
        // Mostly dark/gray pixels with a cluster of vibrant teal
        let mut img = Vec::new();
        for _ in 0..80 {
            img.extend_from_slice(&[20, 20, 22, 255]);
        }
        for _ in 0..20 {
            img.extend_from_slice(&[200, 200, 200, 255]);
        }
        for _ in 0..15 {
            img.extend_from_slice(&[20, 200, 180, 255]);
        }
        let accent = extract_accent_rgb(&img);
        assert!(accent[1] > 150 && accent[2] > 140 && accent[0] < 80, "got {accent:?}");

        // Pure grayscale image falls back to average gray
        let gray: Vec<u8> = [100u8, 100, 100, 255].repeat(16);
        assert_eq!(extract_accent_rgb(&gray), [100, 100, 100]);

        // Fully transparent image falls back to neutral default
        let empty: Vec<u8> = [0u8, 0, 0, 0].repeat(8);
        assert_eq!(extract_accent_rgb(&empty), [128, 128, 138]);
    }

    #[test]
    fn fit_artwork_dims_preserves_aspect_ratio() {
        assert_eq!(fit_artwork_dims(0, 100, 128), None);
        assert_eq!(fit_artwork_dims(64, 64, 128), Some((64, 64)));
        assert_eq!(fit_artwork_dims(512, 256, 128), Some((128, 64)));
        assert_eq!(fit_artwork_dims(200, 400, 128), Some((64, 128)));
        assert_eq!(fit_artwork_dims(10000, 1, 128), Some((128, 1)));
    }

    fn make_session(app_id: &str, name: &str, playing: bool, is_current: bool) -> MediaSessionInfo {
        MediaSessionInfo {
            app_id: app_id.to_string(),
            name: name.to_string(),
            title: "Track".to_string(),
            artist: "Artist".to_string(),
            playing,
            is_current,
        }
    }

    #[test]
    fn select_media_session_respects_priority_order() {
        let sessions = vec![
            make_session("chrome.exe", "Chrome", true, true),
            make_session(
                "SpotifyAB.SpotifyMusic_zpdnekdrzrea0!Spotify",
                "Spotify",
                false,
                false,
            ),
            make_session("vlc.exe", "VLC", true, false),
        ];

        // 1. Explicit selected_source beats preferred_player and is_current (case-insensitive).
        assert_eq!(
            select_media_session_index(&sessions, Some("VLC.EXE"), "Spotify", true),
            Some(2)
        );
        // 2. preferred_player matches friendly name or app_id (case-insensitive) over is_current.
        assert_eq!(
            select_media_session_index(&sessions, None, "spotify", true),
            Some(1)
        );
        assert_eq!(
            select_media_session_index(
                &sessions,
                None,
                "spotifyab.spotifymusic_zpdnekdrzrea0!spotify",
                false
            ),
            Some(1)
        );
        // 3. preferred_player missing + include_other_players=false -> None (no media).
        assert_eq!(
            select_media_session_index(&sessions, None, "Apple Music", false),
            None
        );
        // 4. preferred_player missing + include_other_players=true -> current session.
        assert_eq!(
            select_media_session_index(&sessions, None, "Apple Music", true),
            Some(0)
        );
        // 5. Automatic with no current session falls back to first playing session.
        let no_current = vec![
            make_session("foo.exe", "Foo", false, false),
            make_session("bar.exe", "Bar", true, false),
            make_session("baz.exe", "Baz", true, false),
        ];
        assert_eq!(
            select_media_session_index(&no_current, None, "", true),
            Some(1)
        );
        // 6. Selected source missing falls back cleanly to preferred_player.
        assert_eq!(
            select_media_session_index(&sessions, Some("missing.exe"), "Spotify", false),
            Some(1)
        );
        // 7. Empty sessions always yields None.
        assert_eq!(select_media_session_index(&[], Some("vlc.exe"), "VLC", true), None);
        // 8. Preferred player matching multiple sessions prefers playing over paused.
        let dup_pref = vec![
            make_session("chrome.exe#1", "Chrome", false, true),
            make_session("chrome.exe#2", "Chrome", true, false),
        ];
        assert_eq!(
            select_media_session_index(&dup_pref, None, "Chrome", false),
            Some(1)
        );
    }

    #[test]
    fn resolve_media_art_refreshes_late_thumbnail_and_dedupes_identical_pixels() {
        let make_art = |byte: u8, gen: u64| MediaArtwork {
            width: 1,
            height: 1,
            rgba: Arc::new(vec![byte, byte, byte, 255]),
            accent_rgb: [byte, byte, byte],
            gen,
        };
        let key = ("Video".to_string(), "Channel".to_string(), String::new());
        let mut cached_key = None;
        let mut cached_art = None;
        let mut art_gen = 0;

        // 1. Initial load caches placeholder (e.g. browser app icon).
        let a1 = resolve_media_art(&mut cached_key, &mut cached_art, &mut art_gen, key.clone(), true, |g| {
            Some(make_art(10, g))
        })
        .unwrap();
        assert_eq!((a1.gen, a1.rgba[0]), (1, 10));

        // 2. Timeline refresh (force_refresh=false) hits cache without re-decoding.
        let mut decoded = false;
        let a2 = resolve_media_art(&mut cached_key, &mut cached_art, &mut art_gen, key.clone(), false, |g| {
            decoded = true;
            Some(make_art(99, g))
        })
        .unwrap();
        assert!(!decoded);
        assert_eq!((a2.gen, a2.rgba[0]), (1, 10));

        // 3. Spurious MediaPropertiesChanged with identical pixels preserves gen.
        let a3 = resolve_media_art(&mut cached_key, &mut cached_art, &mut art_gen, key.clone(), true, |g| {
            Some(make_art(10, g))
        })
        .unwrap();
        assert_eq!((a3.gen, a3.rgba[0]), (1, 10));

        // 4. Late-arriving real thumbnail with same (title, artist, album) replaces placeholder and bumps gen.
        let a4 = resolve_media_art(&mut cached_key, &mut cached_art, &mut art_gen, key, true, |g| {
            Some(make_art(200, g))
        })
        .unwrap();
        assert_eq!((a4.gen, a4.rgba[0]), (2, 200));
        assert_eq!(art_gen, 2);
    }
}
