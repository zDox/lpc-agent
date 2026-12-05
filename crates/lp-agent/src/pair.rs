//! First-start pairing: the player picks their name on a page in the browser, the admin approves,
//! the agent keeps the token.

use crate::config::DeviceState;
use crate::ctrl::Controller;
use lp_api::{DeviceStatus, PairLinkState, PairRequest};
use lp_proto::PlayerId;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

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
) -> Result<(PlayerId, String), String> {
    let mut opened = false;
    while !stop.load(Ordering::Relaxed) {
        let link = ctrl.pair_link(hostname).map_err(|e| e.to_string())?;
        show(&link.url);
        crate::info!("pairing page {} (valid 30 min)", link.url);
        if !opened {
            open(&link.url);
            opened = true;
        }
        while !stop.load(Ordering::Relaxed) {
            match ctrl.pair_link_poll(&link.key) {
                Ok(PairLinkState {
                    player: Some(p), ..
                }) => return Ok((p, link.key)),
                Ok(_) => {}
                Err(e) if e.is_permanent() => break, // expired: new page
                Err(_) => {}
            }
            std::thread::sleep(poll);
        }
    }
    Err("stopped".into())
}

/// Returns the device token, pairing first if needed. `choose` picks the player. Polls every
/// `poll` until approved; `stop` aborts.
pub fn ensure_paired(
    ctrl: &Controller,
    dev: &mut DeviceState,
    dev_file: &Path,
    hostname: &str,
    choose: &dyn Fn() -> Result<(PlayerId, Option<String>), String>,
    poll: Duration,
    stop: &AtomicBool,
) -> Result<String, String> {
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
        let resp = ctrl.pair(&req).map_err(|e| e.to_string())?;
        dev.device = Some(resp.device.clone());
        dev.save(dev_file).map_err(|e| e.to_string())?;
        if let (DeviceStatus::Approved, Some(t)) = (resp.status, resp.token.clone()) {
            dev.token = Some(t.clone());
            dev.save(dev_file).map_err(|e| e.to_string())?;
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
                    dev.save(dev_file).map_err(|e| e.to_string())?;
                    return Ok(t);
                }
                (DeviceStatus::Revoked, _) => {
                    dev.device = None;
                    let _ = dev.save(dev_file);
                    return Err("pairing was rejected by the admin".into());
                }
                _ => {}
            },
            Err(e) if e.is_permanent() => {
                // controller forgot the device (reset between events): start over next time
                dev.device = None;
                let _ = dev.save(dev_file);
                return Err(format!("pairing lost: {e}"));
            }
            Err(_) => {}
        }
        std::thread::sleep(poll);
    }
    Err("stopped".into())
}
