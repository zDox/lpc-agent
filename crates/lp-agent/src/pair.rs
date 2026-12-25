//! First-start pairing: the player picks their name on a page in the browser, the admin approves,
//! the agent keeps the token.

use crate::config::DeviceState;
use crate::ctrl::{CallError, Controller};
use lp_api::{DeviceStatus, PairLinkState, PairRequest};
use lp_proto::PlayerId;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// Why pairing ended without a token.
#[derive(Debug, PartialEq, Eq)]
pub enum PairError {
    /// The admin rejected this PC: do not ask again until the agent restarts.
    Rejected,
    /// The agent is quitting.
    Stopped,
    /// Something the controller refused for good (a page or device it forgot): start over later.
    Failed(String),
}

impl std::fmt::Display for PairError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PairError::Rejected => f.write_str("pairing was rejected by the admin"),
            PairError::Stopped => f.write_str("stopped"),
            PairError::Failed(e) => write!(f, "pairing failed: {e}"),
        }
    }
}

/// Wait `d`, in small steps so `stop` is seen. `false` when stopped.
fn pause(d: Duration, stop: &AtomicBool) -> bool {
    let until = std::time::Instant::now() + d;
    while std::time::Instant::now() < until {
        if stop.load(Ordering::Relaxed) {
            return false;
        }
        std::thread::sleep(d.min(Duration::from_millis(100)));
    }
    !stop.load(Ordering::Relaxed)
}

/// Delay before try `n + 1` after `n` failures in a row: `poll`, doubling, at most 30 s.
fn retry_delay(poll: Duration, n: u32) -> Duration {
    (poll * 2u32.pow(n.min(5))).min(Duration::from_secs(30).max(poll))
}

/// Call `f` until it works, retrying errors that may pass (timeouts, 5xx, a garbled answer) with
/// a growing delay. A permanent error (4xx) is returned at once.
fn retry<T>(
    what: &str,
    poll: Duration,
    stop: &AtomicBool,
    mut f: impl FnMut() -> Result<T, CallError>,
) -> Result<T, PairError> {
    let mut fails = 0;
    loop {
        match f() {
            Ok(v) => return Ok(v),
            Err(e) if e.is_permanent() => return Err(PairError::Failed(format!("{what}: {e}"))),
            Err(e) => {
                crate::warn_!("{what} (will retry): {e}");
                if !pause(retry_delay(poll, fails), stop) {
                    return Err(PairError::Stopped);
                }
                fails += 1;
            }
        }
    }
}

/// The player picks their name on a page of the controller in the browser (brief §3f decision 8:
/// no console window). Opens the page once; a page that expires is replaced quietly (`show` gets
/// every new address, for the tray). Returns the player and the page's key.
pub fn browser_chooser(
    ctrl: &Controller,
    hostname: &str,
    open: &dyn Fn(&str),
    show: &dyn Fn(&str),
    poll: Duration,
    stop: &AtomicBool,
) -> Result<(PlayerId, String), PairError> {
    let mut opened = false;
    // pages the controller dropped right away (a proxy or version mismatch answering 4xx): slow down
    let mut quick_ends = 0;
    while !stop.load(Ordering::Relaxed) {
        let link = retry("pairing page", poll, stop, || ctrl.pair_link(hostname))?;
        show(&link.url);
        crate::info!("pairing page {} (valid 30 min)", link.url);
        if !opened {
            open(&link.url);
            opened = true;
        }
        let made = std::time::Instant::now();
        while !stop.load(Ordering::Relaxed) {
            match ctrl.pair_link_poll(&link.key) {
                Ok(PairLinkState {
                    player: Some(p), ..
                }) => return Ok((p, link.key)),
                Ok(_) => {}
                Err(e) if e.is_permanent() => break, // expired: new page
                Err(_) => {}
            }
            if !pause(poll, stop) {
                return Err(PairError::Stopped);
            }
        }
        if made.elapsed() < Duration::from_secs(60) {
            quick_ends += 1;
        } else {
            quick_ends = 0;
        }
        if !pause(retry_delay(poll, quick_ends), stop) {
            break;
        }
    }
    Err(PairError::Stopped)
}

/// Returns the device token, pairing first if needed. `choose` picks the player. Polls every
/// `poll` until approved; `stop` aborts. Errors that may pass are retried here, with the same
/// request, so the player's choice is not lost.
pub fn ensure_paired(
    ctrl: &Controller,
    dev: &mut DeviceState,
    dev_file: &Path,
    hostname: &str,
    choose: &dyn Fn() -> Result<(PlayerId, Option<String>), PairError>,
    poll: Duration,
    stop: &AtomicBool,
) -> Result<String, PairError> {
    let saved = |dev: &DeviceState| {
        dev.save(dev_file)
            .map_err(|e| PairError::Failed(format!("cannot save {}: {e}", dev_file.display())))
    };
    if let Some(t) = &dev.token {
        return Ok(t.clone());
    }
    let mut device = dev.device.clone();
    if device.is_none() {
        let (player, pair_link) = choose()?;
        let req = PairRequest {
            player,
            hostname: hostname.to_string(),
            agent_version: crate::update::VERSION.to_string(),
            pair_link,
        };
        let resp = retry("pairing", poll, stop, || ctrl.pair(&req))?;
        dev.device = Some(resp.device.clone());
        saved(dev)?;
        if let (DeviceStatus::Approved, Some(t)) = (resp.status, resp.token.clone()) {
            dev.token = Some(t.clone());
            saved(dev)?;
            return Ok(t);
        }
        device = Some(resp.device);
    }
    let device = device.unwrap_or_default();
    while !stop.load(Ordering::Relaxed) {
        match ctrl.pair_poll(&device) {
            Ok(r) => match (r.status, r.token) {
                (DeviceStatus::Approved, Some(t)) => {
                    dev.token = Some(t.clone());
                    saved(dev)?;
                    return Ok(t);
                }
                (DeviceStatus::Revoked, _) => {
                    dev.device = None;
                    let _ = dev.save(dev_file);
                    return Err(PairError::Rejected);
                }
                _ => {}
            },
            Err(e) if e.is_permanent() => {
                // controller forgot the device (reset between events): start over
                dev.device = None;
                let _ = dev.save(dev_file);
                return Err(PairError::Failed(format!("pairing lost: {e}")));
            }
            Err(_) => {}
        }
        if !pause(poll, stop) {
            break;
        }
    }
    Err(PairError::Stopped)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retry_delay_grows_and_caps() {
        let p = Duration::from_secs(2);
        assert_eq!(retry_delay(p, 0), p);
        assert_eq!(retry_delay(p, 1), Duration::from_secs(4));
        assert_eq!(retry_delay(p, 3), Duration::from_secs(16));
        assert_eq!(retry_delay(p, 9), Duration::from_secs(30));
    }

    #[test]
    fn retry_keeps_going_on_transient_and_stops_on_permanent() {
        let stop = AtomicBool::new(false);
        let mut n = 0;
        let r = retry("t", Duration::from_millis(1), &stop, || {
            n += 1;
            if n < 3 {
                Err(CallError::Transport("timeout".into()))
            } else {
                Ok(n)
            }
        });
        assert_eq!(r, Ok(3));
        let r: Result<(), _> = retry("t", Duration::from_millis(1), &stop, || {
            Err(CallError::Status(404, "gone".into()))
        });
        assert!(matches!(r, Err(PairError::Failed(_))));
        stop.store(true, Ordering::Relaxed);
        let r: Result<(), _> = retry("t", Duration::from_millis(1), &stop, || {
            Err(CallError::Status(503, "busy".into()))
        });
        assert_eq!(r, Err(PairError::Stopped));
    }
}
