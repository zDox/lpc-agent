//! Windows side of `screen.rs`: DXGI monitors, the foreground window, process list.
#![allow(unsafe_code)]

use crate::screen::{Eyes, Foreground, Monitor};
use windows::Win32::Foundation::{CloseHandle, HWND, POINT, RECT};
use windows::Win32::Graphics::Dxgi::Common::DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020;
use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIFactory1, IDXGIOutput6};
use windows::Win32::Graphics::Gdi::{
    ClientToScreen, DEVMODEW, ENUM_CURRENT_SETTINGS, EnumDisplaySettingsW, GetMonitorInfoW,
    MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow,
};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetClientRect, GetForegroundWindow, GetWindowThreadProcessId, IsIconic, MONITORINFOF_PRIMARY,
};
use windows::core::{Interface, PCWSTR};

fn utf16(s: &[u16]) -> String {
    String::from_utf16_lossy(&s[..s.iter().position(|c| *c == 0).unwrap_or(s.len())])
}

/// All monitors attached to the desktop, in DXGI order (the order `ddagrab` uses).
pub fn monitors() -> Vec<Monitor> {
    let mut out = Vec::new();
    // SAFETY: plain DXGI/GDI enumeration; every struct is sized as documented and COM objects are
    // released by the windows crate wrappers.
    unsafe {
        let Ok(factory) = CreateDXGIFactory1::<IDXGIFactory1>() else {
            return out;
        };
        let mut a = 0;
        while let Ok(adapter) = factory.EnumAdapters1(a) {
            let (vendor, gpu) = adapter
                .GetDesc1()
                .map_or((0, String::new()), |d| (d.VendorId, utf16(&d.Description)));
            let mut o = 0;
            while let Ok(output) = adapter.EnumOutputs(o) {
                if let Ok(d) = output.GetDesc()
                    && d.AttachedToDesktop.as_bool()
                {
                    let hdr = output
                        .cast::<IDXGIOutput6>()
                        .and_then(|x| x.GetDesc1())
                        .is_ok_and(|d| d.ColorSpace == DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020);
                    let mut mi = MONITORINFO {
                        cbSize: size_of::<MONITORINFO>() as u32,
                        ..Default::default()
                    };
                    let _ = GetMonitorInfoW(d.Monitor, &mut mi);
                    let mut dm = DEVMODEW {
                        dmSize: size_of::<DEVMODEW>() as u16,
                        ..Default::default()
                    };
                    let _ = EnumDisplaySettingsW(
                        PCWSTR(d.DeviceName.as_ptr()),
                        ENUM_CURRENT_SETTINGS,
                        &mut dm,
                    );
                    out.push(Monitor {
                        adapter: a,
                        output: o,
                        vendor,
                        gpu: gpu.clone(),
                        device: utf16(&d.DeviceName),
                        handle: d.Monitor.0 as isize,
                        w: dm.dmPelsWidth,
                        h: dm.dmPelsHeight,
                        hz: dm.dmDisplayFrequency,
                        hdr,
                        primary: mi.dwFlags & MONITORINFOF_PRIMARY != 0,
                    });
                }
                o += 1;
            }
            a += 1;
        }
    }
    out
}

/// Names of the graphics cards that are really there (the registry also remembers old ones).
pub fn gpus() -> Vec<String> {
    let mut v = Vec::new();
    // SAFETY: plain DXGI enumeration.
    unsafe {
        let Ok(factory) = CreateDXGIFactory1::<IDXGIFactory1>() else {
            return v;
        };
        while let Ok(a) = factory.EnumAdapters1(v.len() as u32) {
            v.push(
                a.GetDesc1()
                    .map_or(String::new(), |d| utf16(&d.Description)),
            );
        }
    }
    v
}

/// Name and id of every process. A snapshot needs no access to the processes themselves (anti-cheat).
pub fn processes() -> Vec<(u32, String)> {
    let mut v = Vec::new();
    // SAFETY: documented snapshot walk with a correctly sized entry; the handle is closed once.
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return v;
        };
        let mut e = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut more = Process32FirstW(snap, &mut e).is_ok();
        while more {
            v.push((e.th32ProcessID, utf16(&e.szExeFile)));
            more = Process32NextW(snap, &mut e).is_ok();
        }
        let _ = CloseHandle(snap);
    }
    v
}

/// Part of `monitor` covered by the window's client area.
fn coverage(hwnd: HWND, mon: &RECT) -> [f32; 4] {
    let mut r = RECT::default();
    let mut p = POINT::default();
    // SAFETY: both calls only write the passed structs; a vanished window gives an empty rect.
    unsafe {
        let _ = GetClientRect(hwnd, &mut r);
        let _ = ClientToScreen(hwnd, &mut p);
    }
    let (w, h) = (
        (mon.right - mon.left).max(1) as f32,
        (mon.bottom - mon.top).max(1) as f32,
    );
    let fx = |x: i32| ((x - mon.left) as f32 / w).clamp(0.0, 1.0);
    let fy = |y: i32| ((y - mon.top) as f32 / h).clamp(0.0, 1.0);
    [fx(p.x), fy(p.y), fx(p.x + r.right), fy(p.y + r.bottom)]
}

/// Remembers the name of the last foreground process: the process list is read only on a change.
#[derive(Default)]
pub struct WinEyes {
    last: Option<(u32, String)>,
}

impl Eyes for WinEyes {
    fn foreground(&mut self) -> Option<Foreground> {
        // SAFETY: documented window queries without ownership; stale handles make them fail.
        unsafe {
            let hwnd = GetForegroundWindow();
            if hwnd.is_invalid() || IsIconic(hwnd).as_bool() {
                return None;
            }
            let mut pid = 0;
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
            if self.last.as_ref().is_none_or(|l| l.0 != pid) {
                self.last = processes().into_iter().find(|p| p.0 == pid);
            }
            let exe = self.last.as_ref()?.1.clone();
            let mon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
            let mut mi = MONITORINFO {
                cbSize: size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if !GetMonitorInfoW(mon, &mut mi).as_bool() {
                return None;
            }
            Some(Foreground {
                pid,
                exe,
                monitor: mon.0 as isize,
                rect: coverage(hwnd, &mi.rcMonitor),
            })
        }
    }

    fn monitors(&mut self) -> Vec<Monitor> {
        monitors()
    }

    fn find_process(&mut self, exes: &[String], current: u32) -> Option<u32> {
        let mut all = processes();
        all.retain(|(_, n)| crate::screen::is_game(exes, n));
        all.iter()
            .find(|p| p.0 == current)
            .or(all.first())
            .map(|p| p.0)
    }
}
