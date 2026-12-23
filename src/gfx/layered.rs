use std::ffi::c_void;
use tiny_skia::Pixmap;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, SIZE, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetDC, ReleaseDC, SelectObject,
    AC_SRC_ALPHA, AC_SRC_OVER, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION, DIB_RGB_COLORS,
    HDC, HBITMAP, HGDIOBJ,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetSystemMetrics, LoadCursorW, LoadImageW,
    RegisterClassExW, SendMessageW, UpdateLayeredWindow, CS_DBLCLKS, CS_HREDRAW, CS_VREDRAW,
    HICON, ICON_BIG, ICON_SMALL, IDC_ARROW, IMAGE_ICON, LR_DEFAULTCOLOR, LR_SHARED, SM_CXICON,
    SM_CXSMICON, SM_CYICON, SM_CYSMICON, ULW_ALPHA, WM_SETICON, WNDCLASSEXW, WNDPROC,
    WS_EX_APPWINDOW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_EX_TRANSPARENT, WS_POPUP,
};

pub struct LayeredWindow {
    pub hwnd: HWND,
    mem_dc: HDC,
    hbmp: HBITMAP,
    old_obj: HGDIOBJ,
    bits: *mut u8,
    width: i32,
    height: i32,
}

impl LayeredWindow {
    pub fn create(
        class_name: PCWSTR,
        title: PCWSTR,
        activatable: bool,
        wndproc: WNDPROC,
    ) -> Result<Self, String> {
        let mut ex_style = WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_TOPMOST;
        if !activatable {
            ex_style |= WS_EX_NOACTIVATE;
        }
        Self::create_with_style(class_name, title, ex_style, wndproc)
    }

    pub fn create_overlay(class_name: PCWSTR, title: PCWSTR) -> Result<Self, String> {
        let ex_style = WS_EX_LAYERED
            | WS_EX_TOOLWINDOW
            | WS_EX_TOPMOST
            | WS_EX_NOACTIVATE
            | WS_EX_TRANSPARENT;
        Self::create_with_style(class_name, title, ex_style, Some(overlay_wndproc))
    }

    pub fn create_app_window(
        class_name: PCWSTR,
        title: PCWSTR,
        wndproc: WNDPROC,
    ) -> Result<Self, String> {
        let ex_style = WS_EX_LAYERED | WS_EX_APPWINDOW;
        Self::create_with_style(class_name, title, ex_style, wndproc)
    }

    fn create_with_style(
        class_name: PCWSTR,
        title: PCWSTR,
        ex_style: windows::Win32::UI::WindowsAndMessaging::WINDOW_EX_STYLE,
        wndproc: WNDPROC,
    ) -> Result<Self, String> {
        unsafe {
            let hinst = GetModuleHandleW(None).map_err(|e| e.to_string())?;
            let big_icon = load_app_icon(false);
            let small_icon = load_app_icon(true);
            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                style: CS_HREDRAW | CS_VREDRAW | CS_DBLCLKS,
                lpfnWndProc: wndproc,
                hInstance: hinst.into(),
                hIcon: big_icon,
                hIconSm: small_icon,
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                lpszClassName: class_name,
                ..Default::default()
            };
            // RegisterClassExW fails if already registered; ignore ERROR_CLASS_ALREADY_EXISTS.
            let _ = RegisterClassExW(&wc);

            let hwnd = CreateWindowExW(
                ex_style,
                class_name,
                title,
                WS_POPUP,
                0,
                0,
                1,
                1,
                None,
                None,
                hinst,
                None,
            )
            .map_err(|e| format!("CreateWindowExW failed: {e}"))?;

            if !big_icon.is_invalid() {
                let _ = SendMessageW(hwnd, WM_SETICON, WPARAM(ICON_BIG as usize), LPARAM(big_icon.0 as isize));
            }
            if !small_icon.is_invalid() {
                let _ = SendMessageW(
                    hwnd,
                    WM_SETICON,
                    WPARAM(ICON_SMALL as usize),
                    LPARAM(small_icon.0 as isize),
                );
            }

            Ok(Self {
                hwnd,
                mem_dc: HDC::default(),
                hbmp: HBITMAP::default(),
                old_obj: HGDIOBJ::default(),
                bits: std::ptr::null_mut(),
                width: 0,
                height: 0,
            })
        }
    }

    fn ensure_dib(&mut self, w: i32, h: i32) -> bool {
        if w <= 0 || h <= 0 {
            return false;
        }
        if self.width == w && self.height == h && !self.bits.is_null() {
            return true;
        }
        unsafe {
            self.free_dib();
            let screen_dc = GetDC(None);
            let mem_dc = CreateCompatibleDC(screen_dc);
            let mut bmi = BITMAPINFO::default();
            bmi.bmiHeader = BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h, // top-down DIB
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            };
            let mut bits: *mut c_void = std::ptr::null_mut();
            let hbmp = CreateDIBSection(mem_dc, &bmi, DIB_RGB_COLORS, &mut bits, None, 0);
            ReleaseDC(None, screen_dc);

            match hbmp {
                Ok(bmp) if !bits.is_null() => {
                    let old_obj = SelectObject(mem_dc, bmp);
                    self.mem_dc = mem_dc;
                    self.hbmp = bmp;
                    self.old_obj = old_obj;
                    self.bits = bits as *mut u8;
                    self.width = w;
                    self.height = h;
                    true
                }
                _ => {
                    if !mem_dc.is_invalid() {
                        let _ = DeleteDC(mem_dc);
                    }
                    false
                }
            }
        }
    }

    pub fn release_surface(&mut self) {
        unsafe {
            self.free_dib();
        }
    }

    unsafe fn free_dib(&mut self) {
        if !self.mem_dc.is_invalid() {
            if !self.old_obj.is_invalid() {
                SelectObject(self.mem_dc, self.old_obj);
                self.old_obj = HGDIOBJ::default();
            }
            if !self.hbmp.is_invalid() {
                let _ = DeleteObject(self.hbmp);
                self.hbmp = HBITMAP::default();
            }
            let _ = DeleteDC(self.mem_dc);
            self.mem_dc = HDC::default();
        }
        self.bits = std::ptr::null_mut();
        self.width = 0;
        self.height = 0;
    }

    /// Copies premultiplied RGBA `pixmap` into the BGRA DIB and calls `UpdateLayeredWindow`.
    pub fn present(&mut self, x: i32, y: i32, pixmap: &Pixmap) {
        let w = pixmap.width() as i32;
        let h = pixmap.height() as i32;
        if !self.ensure_dib(w, h) {
            return;
        }
        let src = pixmap.data();
        let pixel_count = (w * h) as usize;
        unsafe {
            let dst = std::slice::from_raw_parts_mut(self.bits, pixel_count * 4);
            for (s, d) in src.chunks_exact(4).zip(dst.chunks_exact_mut(4)) {
                // RGBA -> BGRA (both premultiplied)
                d[0] = s[2];
                d[1] = s[1];
                d[2] = s[0];
                d[3] = s[3];
            }

            let pt_dst = POINT { x, y };
            let size = SIZE { cx: w, cy: h };
            let pt_src = POINT { x: 0, y: 0 };
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: 255,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            let _ = UpdateLayeredWindow(
                self.hwnd,
                None,
                Some(&pt_dst),
                Some(&size),
                self.mem_dc,
                Some(&pt_src),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            );
        }
    }
}

impl Drop for LayeredWindow {
    fn drop(&mut self) {
        unsafe {
            self.free_dib();
            if !self.hwnd.is_invalid() {
                let _ = DestroyWindow(self.hwnd);
                self.hwnd = HWND::default();
            }
        }
    }
}

/// Loads the embedded Canopy application icon resource (`small = true` for 16px/tray/titlebar).
pub fn load_app_icon(small: bool) -> HICON {
    unsafe {
        let Ok(hinst) = GetModuleHandleW(None) else {
            return HICON::default();
        };
        let (cx, cy) = if small {
            (GetSystemMetrics(SM_CXSMICON), GetSystemMetrics(SM_CYSMICON))
        } else {
            (GetSystemMetrics(SM_CXICON), GetSystemMetrics(SM_CYICON))
        };
        match LoadImageW(
            hinst,
            PCWSTR(crate::msg::APP_ICON_RES_ID as usize as *const u16),
            IMAGE_ICON,
            cx,
            cy,
            LR_DEFAULTCOLOR | LR_SHARED,
        ) {
            Ok(h) => HICON(h.0),
            Err(_) => HICON::default(),
        }
    }
}

/// Helper to get primary monitor work/full dimensions and DPI scale factor.
pub fn primary_monitor_info() -> (i32, i32, i32, i32, f32) {
    use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTOPRIMARY};
    use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};

    unsafe {
        let hmon = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
        let mut mi = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let _ = GetMonitorInfoW(hmon, &mut mi);
        let mut dpi_x: u32 = 96;
        let mut dpi_y: u32 = 96;
        let _ = GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y);
        let scale = (dpi_x as f32 / 96.0).max(1.0);
        let rc = mi.rcMonitor;
        (rc.left, rc.top, rc.right - rc.left, rc.bottom - rc.top, scale)
    }
}

/// Converts a dip value to physical pixels given `scale`.
#[inline]
pub fn dip(v: f32, scale: f32) -> i32 {
    (v * scale).round() as i32
}

unsafe extern "system" fn overlay_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    DefWindowProcW(hwnd, msg, wparam, lparam)
}
