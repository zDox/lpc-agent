//! LPC agent (clip recording and upload for the player PCs). See `docs/DESIGN.md` §5 and `docs/BRIEF.md` §3f.
//!
//! `lpc-agent`                 normal run (tray, controller connection)
//! `lpc-agent probe`           print GPU, encoder and ffmpeg
//! `lpc-agent check`           the PC check, printed and saved to the desktop
//! `lpc-agent gpu-test [N]`   read the GPU counters for N seconds (auto quality)
//! `lpc-agent capture-test`    record into the ring buffer, cut the last 15 s, remux (no controller)
#![cfg_attr(windows, windows_subsystem = "windows")]
// Tray, hotkey and DXGI code exists only on Windows; on Linux those helpers are test-only.
#![cfg_attr(not(windows), allow(dead_code))]

mod agent;
mod audio;
mod autoquality;
mod blacktest;
mod bundle;
mod capture;
mod check;
mod clock;
mod config;
mod ctrl;
mod hotkey;
mod icon;
mod install;
mod log;
mod lol;
mod modfile;
mod mpegts;
mod pair;
mod platform;
mod proc;
mod queue;
mod recorder;
mod remux;
mod ring;
mod screen;
mod settings;
mod state;
mod testclip;
mod thumb;
mod update;
#[cfg(windows)]
mod win;
#[cfg(windows)]
mod win_audio;
#[cfg(windows)]
mod win_gpu;
#[cfg(windows)]
mod win_info;
#[cfg(windows)]
mod win_notice;
#[cfg(windows)]
mod win_screen;

use config::{AgentConfig, DeviceState, Paths};
use std::io::Write;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// Print to stdout, ignoring errors (a GUI-subsystem exe may have no console).
fn out(s: &str) {
    let _ = writeln!(std::io::stdout(), "{s}");
    crate::info!("{s}");
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let paths = Paths::detect();
    let cli = matches!(
        args.first().map(String::as_str),
        Some("probe" | "capture-test" | "check" | "gpu-test" | "help" | "--help" | "-h")
    );
    if cli {
        platform::attach_console();
    }
    platform::dpi_aware();
    log::init(paths.log_file(), cli);
    if args.first().map(String::as_str) == Some(install::AUTOSTART_ARG)
        && install::party_over(clock::local_ms())
    {
        install::refresh_autostart(false, clock::local_ms());
        return;
    }
    if !cli && !platform::claim_single_instance() {
        return;
    }
    let mut cfg = match AgentConfig::load(&paths.config_file()) {
        Ok(c) => c,
        Err(e) => {
            out(&format!("config error: {e}"));
            std::process::exit(2);
        }
    };
    if cfg.ffmpeg_path.is_none() {
        match bundle::ffmpeg(&paths.data_dir.join("bin")) {
            Ok(p) => cfg.ffmpeg_path = p,
            Err(e) => crate::warn_!("cannot unpack ffmpeg: {e}"),
        }
    }
    let code = match args.first().map(String::as_str) {
        Some("probe") => probe(&cfg),
        Some("capture-test") => capture_test(&cfg, &args[1..]),
        Some("gpu-test") => gpu_test(&args[1..]),
        Some("check") => match check::run_to_file(&cfg, &paths) {
            Ok(f) => {
                out(&std::fs::read_to_string(&f).unwrap_or_default());
                out(&format!("saved: {}", f.display()));
                0
            }
            Err(e) => {
                out(&e);
                1
            }
        },
        Some("help" | "--help" | "-h") => {
            out(
                "usage: lpc-agent [probe | check | capture-test --seconds N --out FILE [--game ID]]",
            );
            0
        }
        None | Some(install::AUTOSTART_ARG | update::UPDATED_ARG) => run(cfg, paths),
        Some(other) => {
            out(&format!("unknown command {other:?}"));
            2
        }
    };
    std::process::exit(code);
}

fn ffmpeg_version(path: &std::path::Path) -> String {
    match proc::command(path).arg("-version").output() {
        Ok(o) => String::from_utf8_lossy(&o.stdout)
            .lines()
            .next()
            .unwrap_or("")
            .to_string(),
        Err(e) => format!("not runnable: {e}"),
    }
}

fn probe(cfg: &AgentConfig) -> i32 {
    let ff = agent::ffmpeg_path(cfg);
    out(&format!("lpc-agent {}", crate::update::VERSION));
    for m in platform::monitors() {
        out(&format!(
            "monitor {}{}: {}x{} @ {} Hz{}, {} (adapter {}, output {}, encoder {})",
            m.device,
            if m.primary { " (primary)" } else { "" },
            m.w,
            m.h,
            m.hz,
            if m.hdr { ", HDR ON" } else { "" },
            m.gpu,
            m.adapter,
            m.output,
            capture::Encoder::from_vendor(m.vendor).name()
        ));
    }
    out(&format!(
        "ffmpeg: {} ({})",
        ff.display(),
        ffmpeg_version(&ff)
    ));
    out(&format!("controller candidates: {:?}", cfg.candidates()));
    0
}

/// Print what the automatic quality sees: the GPU load once a second.
fn gpu_test(args: &[String]) -> i32 {
    let secs: u64 = args.first().and_then(|a| a.parse().ok()).unwrap_or(10);
    let mut c = match autoquality::GpuCounters::open() {
        Ok(c) => c,
        Err(e) => {
            out(&format!("GPU counters not readable: {e}"));
            return 1;
        }
    };
    for _ in 0..secs {
        std::thread::sleep(Duration::from_secs(1));
        match c.read() {
            Some(v) => {
                let s = autoquality::fold(&v);
                out(&format!(
                    "gpu: 3D {:.1} % encode {:.1} % ({} instances)",
                    s.three_d,
                    s.encode,
                    v.len()
                ));
            }
            None => out("gpu: no value yet"),
        }
    }
    0
}

fn arg_value(args: &[String], name: &str) -> Option<String> {
    args.iter()
        .position(|a| a == name)
        .and_then(|i| args.get(i + 1))
        .cloned()
}

fn capture_test(cfg: &AgentConfig, args: &[String]) -> i32 {
    let seconds: u64 = arg_value(args, "--seconds")
        .and_then(|s| s.parse().ok())
        .unwrap_or(20);
    let Some(outfile) = arg_value(args, "--out").map(PathBuf::from) else {
        out("capture-test needs --out FILE");
        return 2;
    };
    let spec = agent::capture_spec(cfg);
    let game = arg_value(args, "--game");
    out(&format!(
        "capture-test: {seconds} s, game {game:?}, via {}",
        spec.ffmpeg.display()
    ));
    match testclip::record(cfg, &spec, game.as_deref(), seconds, 15, &outfile, &|t| {
        out(t)
    }) {
        Ok(()) => {
            out(&format!("wrote {}", outfile.display()));
            0
        }
        Err(e) => {
            out(&e);
            1
        }
    }
}

fn run(cfg: AgentConfig, paths: Paths) -> i32 {
    crate::info!("lpc-agent {} starting", crate::update::VERSION);
    let quit = Arc::new(AtomicBool::new(false));
    let token = DeviceState::load(&paths.device_file()).token;
    install::refresh_autostart(cfg.autostart && token.is_some(), clock::local_ms());
    let spec = agent::capture_spec(&cfg);
    let core = match agent::Core::new(cfg, paths, spec, token, quit.clone()) {
        Ok(c) => c,
        Err(e) => {
            crate::warn_!("cannot create clip directory: {e}");
            return 1;
        }
    };
    let (hk_tx, hk_rx) = std::sync::mpsc::channel();
    core.start(hk_rx);
    platform::run_ui(&core, hk_tx);
    quit.store(true, Ordering::Relaxed);
    std::thread::sleep(Duration::from_millis(600));
    if core.status_snapshot().removing {
        let _ = platform::set_autostart(None);
        log::close();
        let exe = std::env::current_exe().ok();
        let left = install::erase(&core.paths, exe.as_deref(), check::desktop_file());
        if !left.is_empty() {
            let l: Vec<_> = left.iter().map(|p| p.display().to_string()).collect();
            platform::tell(
                "LAN Party Controller agent",
                &format!("Please delete by hand:\n{}", l.join("\n")),
            );
        }
        platform::delete_own_exe();
    } else if let Some(v) = core.staged_update()
        && let Ok(exe) = std::env::current_exe()
    {
        update::apply(&core.paths, &exe, &v);
    }
    0
}
