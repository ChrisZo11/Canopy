pub const WM_APP_BASE: u32 = 0x8000; // WM_APP

pub const WM_APP_TRAY: u32 = WM_APP_BASE + 1;
pub const WM_APP_APPBAR: u32 = WM_APP_BASE + 2;
pub const WM_APP_FRAME: u32 = WM_APP_BASE + 3;
pub const WM_APP_FOREGROUND_CHANGED: u32 = WM_APP_BASE + 5;
pub const WM_APP_TOGGLE_SPOTLIGHT: u32 = WM_APP_BASE + 6;
pub const WM_APP_SWITCHER_NEXT: u32 = WM_APP_BASE + 7;
pub const WM_APP_SWITCHER_PREV: u32 = WM_APP_BASE + 8;
pub const WM_APP_SWITCHER_COMMIT: u32 = WM_APP_BASE + 9;
pub const WM_APP_SWITCHER_CANCEL: u32 = WM_APP_BASE + 10;
pub const WM_APP_SWITCHER_QUIT_SELECTED: u32 = WM_APP_BASE + 11;
pub const WM_APP_SWITCHER_SAME_APP_NEXT: u32 = WM_APP_BASE + 12;
pub const WM_APP_INDEX_READY: u32 = WM_APP_BASE + 13;
pub const WM_APP_OPEN_APPLE_MENU: u32 = WM_APP_BASE + 14;
pub const WM_APP_SHOW_ABOUT: u32 = WM_APP_BASE + 15;
pub const WM_APP_SHOW_FORCE_QUIT: u32 = WM_APP_BASE + 16;
pub const WM_APP_RELOAD_CONFIG: u32 = WM_APP_BASE + 17;
pub const WM_APP_QUIT: u32 = WM_APP_BASE + 18;
pub const WM_APP_SYSCTRL_UPDATED: u32 = WM_APP_BASE + 19;
pub const WM_APP_OPEN_MENUBAR_MENU: u32 = WM_APP_BASE + 20;
pub const WM_APP_OPEN_APP_SUBMENU: u32 = WM_APP_BASE + 21;
pub const WM_APP_SYSTRAY_UPDATED: u32 = WM_APP_BASE + 22;
pub const WM_APP_CHECK_UPDATE: u32 = WM_APP_BASE + 23;
pub const WM_APP_SHOW_ABOUT_CANOPY: u32 = WM_APP_BASE + 24;
pub const WM_APP_PLUGINS_UPDATED: u32 = WM_APP_BASE + 25;
pub const WM_APP_REFRESH_SYSTRAY: u32 = WM_APP_BASE + 26;
pub const WM_APP_NOTCH_VOLUME_HUD: u32 = WM_APP_BASE + 27;
pub const WM_APP_NOTCH_UPDATE: u32 = WM_APP_BASE + 28;

pub const TIMER_CONFIG_POLL: usize = 1;
pub const TIMER_TASKBAR_RESHOW: usize = 2;
pub const TIMER_TRACKER_COALESCE: usize = 3;
pub const TIMER_TASKBAR_GUARD: usize = 4;
pub const TIMER_DEMO: usize = 5;
pub const TIMER_UPDATE_CHECK: usize = 6;
pub const TIMER_FULLSCREEN_SYNC: usize = 7;
pub const TIMER_NOTCH_VOL_HUD: usize = 8;
pub const TIMER_TRIM_MEMORY: usize = 9;

pub const HOTKEY_EMERGENCY_QUIT: i32 = 1;

pub const TRAY_ICON_ID: u32 = 1;
pub const APP_ICON_RES_ID: u16 = 1;

/// Magic `dwExtraInfo` value used for synthetic `SendInput` events so our LL hook ignores them.
pub const INJECT_MAGIC: usize = 0x4D41_4353; // "MACS"
