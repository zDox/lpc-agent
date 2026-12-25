//! Facts about the PC for "Check my PC", and small shell helpers.
#![allow(unsafe_code)]

use crate::check::{Net, NetKind, PcFacts};
use crate::win::tell;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
use windows::Win32::NetworkManagement::IpHelper::{
    GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_DNS_SERVER, GAA_FLAG_SKIP_MULTICAST, GetAdaptersAddresses,
    IF_TYPE_ETHERNET_CSMACD, IF_TYPE_IEEE80211, IF_TYPE_SOFTWARE_LOOPBACK, IP_ADAPTER_ADDRESSES_LH,
};
use windows::Win32::NetworkManagement::Ndis::IfOperStatusUp;
use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::Registry::{
    HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, REG_SZ, REG_VALUE_TYPE, RRF_RT_REG_SZ,
    RegDeleteKeyValueW, RegGetValueW, RegSetKeyValueW,
};
use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows::Win32::UI::Shell::{
    FOLDERID_Desktop, KF_FLAG_DEFAULT, SHGetKnownFolderPath, ShellExecuteW,
};
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::{HSTRING, PCWSTR, PWSTR, w};

fn reg(key: &str, value: &str) -> String {
    let mut buf = [0u16; 512];
    let mut len = size_of_val(&buf) as u32;
    let mut ty = REG_VALUE_TYPE(0);
    // SAFETY: `len` is the size of `buf` in bytes; RegGetValueW terminates the string.
    let r = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            &HSTRING::from(key),
            &HSTRING::from(value),
            RRF_RT_REG_SZ,
            Some(&mut ty),
            Some(buf.as_mut_ptr().cast()),
            Some(&mut len),
        )
    };
    if r != ERROR_SUCCESS {
        return String::new();
    }
    let n = buf.iter().position(|c| *c == 0).unwrap_or(0);
    String::from_utf16_lossy(&buf[..n]).trim().to_string()
}

fn network() -> Vec<Net> {
    let mut out = Vec::new();
    let mut size = 64 * 1024u32;
    // u64 elements: the structs need 8-byte alignment
    let mut buf = vec![0u64; size as usize / 8];
    // SAFETY: the list lives in `buf`, which outlives the walk; strings are copied.
    unsafe {
        let first = buf.as_mut_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>();
        let flags = GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER;
        if GetAdaptersAddresses(0, flags, None, Some(first), &mut size) != 0 {
            return out;
        }
        let mut p: *const IP_ADAPTER_ADDRESSES_LH = first;
        while let Some(a) = p.as_ref() {
            p = a.Next;
            if a.OperStatus != IfOperStatusUp || a.IfType == IF_TYPE_SOFTWARE_LOOPBACK {
                continue;
            }
            let name = a.Description.to_string().unwrap_or_default();
            let low = name.to_lowercase();
            let virt = [
                "virtual",
                "vpn",
                "tap",
                "tun",
                "tailscale",
                "zerotier",
                "hamachi",
                "hyper-v",
                "vmware",
                "wireguard",
                "radmin",
            ]
            .iter()
            .any(|k| low.contains(k));
            let kind = match a.IfType {
                _ if virt => NetKind::Virtual,
                IF_TYPE_ETHERNET_CSMACD => NetKind::Cable,
                IF_TYPE_IEEE80211 => NetKind::Wifi,
                _ => NetKind::Virtual,
            };
            out.push(Net {
                name,
                kind,
                mbit: a.TransmitLinkSpeed / 1_000_000,
            });
        }
    }
    out
}

pub fn pc_facts(data_dir: &Path) -> PcFacts {
    let nt = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion";
    let build = reg(nt, "CurrentBuild");
    let build_no: u32 = build.parse().unwrap_or(0);
    let mut mem = MEMORYSTATUSEX {
        dwLength: size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    let mut free = 0u64;
    // SAFETY: both calls only fill the passed values.
    unsafe {
        let _ = GlobalMemoryStatusEx(&mut mem);
        let _ = GetDiskFreeSpaceExW(
            &HSTRING::from(data_dir.as_os_str()),
            Some(&mut free),
            None,
            None,
        );
    }
    let class = r"SYSTEM\CurrentControlSet\Control\Class\{4d36e968-e325-11ce-bfc1-08002be10318}";
    let present = crate::win_screen::gpus();
    let gpu_drivers = (0..16)
        .map(|i| format!(r"{class}\{i:04}"))
        .filter_map(|k| {
            let name = reg(&k, "DriverDesc");
            present
                .contains(&name)
                .then(|| format!("{name}, driver {}", reg(&k, "DriverVersion")))
        })
        .collect();
    PcFacts {
        // the registry still says "Windows 10" on Windows 11
        windows: format!(
            "{} {} (build {build})",
            if build_no >= 22000 {
                "Windows 11"
            } else {
                "Windows 10"
            },
            reg(nt, "DisplayVersion"),
        ),
        build: build_no,
        cpu: reg(
            r"HARDWARE\DESCRIPTION\System\CentralProcessor\0",
            "ProcessorNameString",
        ),
        ram_mb: mem.ullTotalPhys / 1024 / 1024,
        free_disk_mb: free / 1_000_000,
        gpu_drivers,
        network: network(),
    }
}

/// The desktop folder, also when OneDrive moved it.
pub fn desktop_dir() -> Option<PathBuf> {
    // SAFETY: the returned string is copied and freed once.
    unsafe {
        let p: PWSTR = SHGetKnownFolderPath(&FOLDERID_Desktop, KF_FLAG_DEFAULT, None).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0.cast()));
        s.map(PathBuf::from)
    }
}

/// Open a file or web address with the player's default program. Only through
/// `platform::open_url` / `open_file`, which check the target first.
pub fn shell_open(target: &str) {
    // SAFETY: strings outlive the call; no window handle is passed.
    unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            &HSTRING::from(target),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        );
    }
}

const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const RUN_NAME: &str = "LAN Party Controller agent";

/// Entry in the current user's Run key; `None` removes it.
pub fn set_autostart(command: Option<&str>) -> Result<(), String> {
    let (key, name) = (HSTRING::from(RUN), HSTRING::from(RUN_NAME));
    // SAFETY: strings outlive the calls; the length is the string in bytes with its terminator.
    let r = unsafe {
        match command {
            Some(c) => {
                let v: Vec<u16> = c.encode_utf16().chain([0]).collect();
                RegSetKeyValueW(
                    HKEY_CURRENT_USER,
                    &key,
                    &name,
                    REG_SZ.0,
                    Some(v.as_ptr().cast()),
                    (v.len() * 2) as u32,
                )
            }
            None => match RegDeleteKeyValueW(HKEY_CURRENT_USER, &key, &name) {
                ERROR_FILE_NOT_FOUND => ERROR_SUCCESS,
                r => r,
            },
        }
    };
    if r == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(format!("registry error {}", r.0))
    }
}

/// A running exe cannot delete itself: a hidden cmd does it once we are gone (tries for 20 s).
/// The path travels in an environment variable, expanded late (`!…!`),
/// so no character in it needs quoting.
pub fn delete_own_exe() {
    use std::os::windows::process::CommandExt;
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let r = std::process::Command::new("cmd")
        .raw_arg(r#"/v:on /c "for /l %i in (1,1,20) do @(ping -n 2 127.0.0.1 >nul & del /f /q "!LPC_EXE!" 2>nul & if not exist "!LPC_EXE!" exit)""#)
        .env("LPC_EXE", exe)
        .current_dir(std::env::temp_dir())
        .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
        // after the pairing console our own handles are stale: inheriting them fails
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    if let Err(e) = r {
        tell(
            "LAN Party Controller agent",
            &format!("Please delete the program by hand ({e})."),
        );
    }
}
