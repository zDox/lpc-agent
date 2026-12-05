//! The "Clip saved" box (brief §3f decision 9): a small dark box at the top right of the monitor
//! the player looks at, for 2 s. It never takes focus, lets clicks through and is left out of
//! screen captures (`WDA_EXCLUDEFROMCAPTURE`, Windows 10 2004+), so it is not in the clips.
#![allow(unsafe_code)]

use std::sync::Mutex;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateFontW, CreateSolidBrush, DT_CENTER, DT_SINGLELINE, DT_VCENTER, DeleteObject,
    DrawTextW, EndPaint, FillRect, GetMonitorInfoW, HGDIOBJ, InvalidateRect,
    MONITOR_DEFAULTTOPRIMARY, MONITORINFO, MonitorFromWindow, PAINTSTRUCT, SelectObject, SetBkMode,
    SetTextColor, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetClientRect, GetForegroundWindow,
    HWND_TOPMOST, LWA_ALPHA, RegisterClassW, SW_SHOWNOACTIVATE, SWP_NOACTIVATE,
    SetLayeredWindowAttributes, SetWindowDisplayAffinity, SetWindowPos, ShowWindow,
    WDA_EXCLUDEFROMCAPTURE, WM_PAINT, WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};
use windows::core::{PCWSTR, w};

const SHOW_FOR: Duration = Duration::from_secs(2);
const W: i32 = 260;
const H: i32 = 56;
const MARGIN: i32 = 32;

/// Text of the box, read by the window procedure.
static TEXT: Mutex<String> = Mutex::new(String::new());

pub struct Notice {
    hwnd: Option<(HWND, Instant)>,
    registered: bool,
}

impl Notice {
    pub fn new() -> Self {
        Self {
            hwnd: None,
            registered: false,
        }
    }

    /// Show `text` (again) for 2 s. Call from the UI thread.
    pub fn show(&mut self, text: &str) {
        *TEXT.lock().unwrap_or_else(|e| e.into_inner()) = text.to_string();
        if let Some((h, at)) = &mut self.hwnd {
            *at = Instant::now();
            // SAFETY: `h` is our live window on this thread.
            unsafe {
                let _ = InvalidateRect(Some(*h), None, true);
            }
            return;
        }
        match self.create() {
            Ok(h) => self.hwnd = Some((h, Instant::now())),
            Err(e) => crate::warn_!("notice box: {e}"),
        }
    }

    /// Close the box when its time is up. Call often from the UI thread.
    pub fn tick(&mut self) {
        if let Some((h, at)) = self.hwnd
            && at.elapsed() >= SHOW_FOR
        {
            // SAFETY: our window, destroyed once on the thread that made it.
            unsafe {
                let _ = DestroyWindow(h);
            }
            self.hwnd = None;
        }
    }

    fn create(&mut self) -> windows::core::Result<HWND> {
        // SAFETY: plain window creation on the UI thread (which pumps messages); the class name
        // is static, the window procedure only paints.
        unsafe {
            let inst = GetModuleHandleW(None)?;
            let class = w!("LpcAgentNotice");
            if !self.registered {
                let wc = WNDCLASSW {
                    lpfnWndProc: Some(proc_),
                    hInstance: inst.into(),
                    lpszClassName: class,
                    ..Default::default()
                };
                if RegisterClassW(&wc) == 0 {
                    return Err(windows::core::Error::from_thread());
                }
                self.registered = true;
            }
            // the monitor the player looks at (the game's, usually)
            let mon = MonitorFromWindow(GetForegroundWindow(), MONITOR_DEFAULTTOPRIMARY);
            let mut mi = MONITORINFO {
                cbSize: size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            let _ = GetMonitorInfoW(mon, &mut mi);
            let r = mi.rcMonitor;
            let (x, y) = (r.right - W - MARGIN, r.top + MARGIN);
            let h = CreateWindowExW(
                WS_EX_TOPMOST
                    | WS_EX_TOOLWINDOW
                    | WS_EX_NOACTIVATE
                    | WS_EX_LAYERED
                    | WS_EX_TRANSPARENT,
                class,
                PCWSTR::null(),
                WS_POPUP,
                x,
                y,
                W,
                H,
                None,
                None,
                Some(inst.into()),
                None,
            )?;
            let _ = SetLayeredWindowAttributes(h, COLORREF(0), 230, LWA_ALPHA);
            if let Err(e) = SetWindowDisplayAffinity(h, WDA_EXCLUDEFROMCAPTURE) {
                crate::warn_!("notice box stays in captures (Windows older than 2004?): {e}");
            }
            let _ = SetWindowPos(h, Some(HWND_TOPMOST), x, y, W, H, SWP_NOACTIVATE);
            let _ = ShowWindow(h, SW_SHOWNOACTIVATE);
            Ok(h)
        }
    }
}

extern "system" fn proc_(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    // SAFETY: standard WM_PAINT handling for our own window; GDI objects are freed again.
    unsafe {
        if msg == WM_PAINT {
            let mut ps = PAINTSTRUCT::default();
            let dc = BeginPaint(h, &mut ps);
            let mut rc = RECT::default();
            let _ = GetClientRect(h, &mut rc);
            let bg = CreateSolidBrush(COLORREF(0x0020_2020));
            FillRect(dc, &rc, bg);
            let _ = DeleteObject(HGDIOBJ(bg.0));
            let font = CreateFontW(
                22,
                0,
                0,
                0,
                600,
                0,
                0,
                0,
                Default::default(),
                Default::default(),
                Default::default(),
                Default::default(),
                0,
                w!("Segoe UI"),
            );
            let old = SelectObject(dc, HGDIOBJ(font.0));
            SetBkMode(dc, TRANSPARENT);
            SetTextColor(dc, COLORREF(0x00FF_FFFF));
            let text = TEXT.lock().unwrap_or_else(|e| e.into_inner()).clone();
            let mut wide: Vec<u16> = text.encode_utf16().collect();
            DrawTextW(
                dc,
                &mut wide,
                &mut rc,
                DT_CENTER | DT_VCENTER | DT_SINGLELINE,
            );
            SelectObject(dc, old);
            let _ = DeleteObject(HGDIOBJ(font.0));
            let _ = EndPaint(h, &ps);
            return LRESULT(0);
        }
        DefWindowProcW(h, msg, wp, lp)
    }
}
