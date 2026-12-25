//! Windows-only: console, DPI, tray icon + global hotkey message loop.
#![allow(unsafe_code)]

use crate::agent::Core;
use crate::icon;
use crate::state::TrayState;
use global_hotkey::hotkey::HotKey;
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};
use std::str::FromStr;
use std::sync::atomic::Ordering;
use std::sync::mpsc::Sender;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};
use tray_icon::menu::{Menu, MenuEvent, MenuItem};
use tray_icon::{Icon, TrayIcon, TrayIconBuilder};
use windows::Win32::Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE};
use windows::Win32::System::Console::{ATTACH_PARENT_PROCESS, AttachConsole};
use windows::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
    SetInformationJobObject,
};
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, IDYES, MB_ICONINFORMATION, MB_ICONQUESTION, MB_OK, MB_SETFOREGROUND,
    MB_YESNO, MSG, MessageBoxW, PM_REMOVE, PeekMessageW, TranslateMessage,
};
use windows::core::{HSTRING, w};

/// CLI modes: print into the console we were started from (the exe is a GUI-subsystem binary).
pub fn attach_console() {
    // SAFETY: documented Win32 call without pointers.
    unsafe {
        let _ = AttachConsole(ATTACH_PARENT_PROCESS);
    }
}

/// `false` (after telling the player) if an agent already runs in this Windows session. Windows
/// releases the mutex when the process ends, also after a crash.
pub fn claim_single_instance() -> bool {
    // SAFETY: documented Win32 calls with static strings. The handle stays open:
    // the mutex lives as long as the process (or until an update). GetLastError directly follows CreateMutexW.
    unsafe {
        match CreateMutexW(None, false, w!("Local\\lan-party-lpc-agent")) {
            Ok(_) if GetLastError() == ERROR_ALREADY_EXISTS => {
                crate::info!("another agent is already running, exiting");
                MessageBoxW(
                    None,
                    w!(
                        "The agent is already running. Look for its icon in the tray next to the clock."
                    ),
                    w!("LAN Party Controller agent"),
                    MB_OK | MB_ICONINFORMATION,
                );
                false
            }
            Ok(h) => {
                let _ = INSTANCE.set(h.0 as isize);
                true
            }
            Err(e) => {
                crate::warn_!("single-instance check failed: {e}");
                true
            }
        }
    }
}

static INSTANCE: OnceLock<isize> = OnceLock::new();

/// Let the next version start while we still watch it.
pub fn release_single_instance() {
    if let Some(h) = INSTANCE.get() {
        // SAFETY: our own handle, closed once: `main` calls this last and only once.
        unsafe {
            let _ = CloseHandle(HANDLE(*h as *mut _));
        }
    }
}

/// Put a child into a job that Windows closes, and with it the child, when the agent is gone.
pub fn tie_to_agent(child: &std::process::Child) {
    use std::os::windows::io::AsRawHandle;
    static JOB: OnceLock<Option<isize>> = OnceLock::new();
    // SAFETY: documented job setup with a correctly sized struct. The job handle is kept open for
    // the life of the process on purpose; the child's handle is valid while `child` is borrowed.
    unsafe {
        let job = JOB.get_or_init(|| {
            let job = CreateJobObjectW(None, None).ok()?;
            let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                std::ptr::from_ref(&info).cast(),
                size_of_val(&info) as u32,
            )
            .ok()?;
            Some(job.0 as isize)
        });
        if let Some(j) = job
            && let Err(e) =
                AssignProcessToJobObject(HANDLE(*j as *mut _), HANDLE(child.as_raw_handle()))
        {
            crate::warn_!("cannot tie ffmpeg to the agent: {e}");
        }
    }
}

/// Window positions in real pixels, whatever the display scaling.
pub fn dpi_aware() {
    // SAFETY: documented call without pointers; must run before the first window exists.
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
}

fn make_icon(s: TrayState) -> Option<Icon> {
    Icon::from_rgba(icon::rgba(s), icon::SIZE, icon::SIZE).ok()
}

/// Yes/no question in front of everything; blocks the calling thread.
pub fn ask(title: &str, text: &str) -> bool {
    // SAFETY: the strings outlive the call.
    unsafe {
        MessageBoxW(
            None,
            &HSTRING::from(text),
            &HSTRING::from(title),
            MB_YESNO | MB_ICONQUESTION | MB_SETFOREGROUND,
        ) == IDYES
    }
}

pub fn tell(title: &str, text: &str) {
    // SAFETY: the strings outlive the call.
    unsafe {
        MessageBoxW(
            None,
            &HSTRING::from(text),
            &HSTRING::from(title),
            MB_OK | MB_ICONINFORMATION | MB_SETFOREGROUND,
        );
    }
}

/// Swap the registered hotkey for `text`; on failure the old one stays.
fn register_hotkey(m: &GlobalHotKeyManager, old: Option<HotKey>, text: &str) -> Option<HotKey> {
    let hk = match HotKey::from_str(&crate::hotkey::normalize(text)) {
        Ok(h) => h,
        Err(e) => {
            crate::warn_!("hotkey {text:?} not understood: {e}");
            return old;
        }
    };
    if old == Some(hk) {
        return old;
    }
    if let Some(o) = old {
        let _ = m.unregister(o);
    }
    match m.register(hk) {
        Ok(()) => {
            crate::info!("hotkey {text} registered");
            Some(hk)
        }
        Err(e) => {
            crate::warn_!("hotkey {text} not registered: {e}");
            if let Some(o) = old {
                let _ = m.register(o);
            }
            old
        }
    }
}

/// Tray icon, menu and hotkey on the calling (main) thread until quit.
pub fn run_ui(core: &Arc<Core>, hotkey_tx: Sender<Instant>) {
    let menu = Menu::new();
    let join = MenuItem::new("Join game", false, None);
    let open = MenuItem::new("Open my page", true, None);
    let settings = MenuItem::new("Recording settings", true, None);
    let check = MenuItem::new("Check my PC", true, None);
    let remove = MenuItem::new("Remove from this PC", true, None);
    let quit = MenuItem::new("Quit", true, None);
    let _ = menu.append(&join);
    let _ = menu.append(&open);
    let _ = menu.append(&settings);
    let _ = menu.append(&check);
    let _ = menu.append(&remove);
    let _ = menu.append(&quit);
    let tray: Option<TrayIcon> = TrayIconBuilder::new()
        .with_menu(Box::new(menu))
        .with_tooltip("LAN Party Controller agent")
        .with_icon(
            make_icon(TrayState::Disconnected)
                .unwrap_or_else(|| Icon::from_rgba(vec![0; 4], 1, 1).expect("1x1 icon")),
        )
        .build()
        .map_err(|e| crate::warn_!("tray icon failed: {e}"))
        .ok();

    let manager = GlobalHotKeyManager::new()
        .map_err(|e| crate::warn_!("hotkey manager failed: {e}"))
        .ok();
    let mut hotkey: Option<HotKey> = None;
    let mut hk_gen = u64::MAX;
    let mut notice = crate::win_notice::Notice::new();
    let mut shown: Option<TrayState> = None;
    let mut last_tip = String::new();
    let mut last_join: Option<String> = None;
    let mut last_update = Instant::now() - Duration::from_secs(10);
    while !core.quit.load(Ordering::Relaxed) {
        // the player changed the hotkey on their page: take the new one at once
        let g = core.settings_gen.load(Ordering::Relaxed);
        if g != hk_gen {
            hk_gen = g;
            if let Some(m) = &manager {
                hotkey = register_hotkey(m, hotkey.take(), &core.settings().hotkey);
            }
        }
        if let Some(t) = core.take_notice() {
            notice.show(&t);
        }
        notice.tick();
        // SAFETY: standard message pump on the thread that owns the tray and hotkey windows.
        unsafe {
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        while let Ok(ev) = GlobalHotKeyEvent::receiver().try_recv() {
            if Some(ev.id) == hotkey.map(|h| h.id()) && ev.state == HotKeyState::Pressed {
                let _ = hotkey_tx.send(Instant::now());
            }
        }
        while let Ok(ev) = MenuEvent::receiver().try_recv() {
            if ev.id == join.id() {
                core.open_join();
            } else if ev.id == open.id() {
                core.open_page(crate::agent::Page::Home);
            } else if ev.id == settings.id() {
                core.open_page(crate::agent::Page::Settings);
            } else if ev.id == check.id() {
                core.check_pc(false);
            } else if ev.id == remove.id() {
                core.remove();
            } else if ev.id == quit.id() {
                core.quit.store(true, Ordering::Relaxed);
            }
        }
        if last_update.elapsed() >= Duration::from_millis(500) {
            last_update = Instant::now();
            let st = core.status_snapshot();
            let link = st.join.as_ref().map(|l| l.title.clone());
            if link != last_join {
                match &link {
                    Some(t) => {
                        join.set_text(format!("Join {t}"));
                        join.set_enabled(true);
                    }
                    None => {
                        join.set_text("Join game");
                        join.set_enabled(false);
                    }
                }
                last_join = link;
            }
            if let Some(t) = &tray {
                let state = st.tray_state();
                if shown != Some(state) {
                    shown = Some(state);
                    let _ = t.set_icon(make_icon(state));
                }
                let tip = st.tooltip();
                if tip != last_tip {
                    let _ = t.set_tooltip(Some(&tip));
                    last_tip = tip;
                }
            }
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}
