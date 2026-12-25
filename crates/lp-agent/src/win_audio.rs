//! WASAPI: the sound of one process (the game), of the whole PC, or of the microphone, into an audio ring.
#![allow(unsafe_code)]

use crate::audio::{CHANNELS, RATE, SharedAudio, Source, with_ring};
use crate::clock::Clock;
use crate::screen::{GameView, PID_ALL, PID_NONE};
use std::mem::ManuallyDrop;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::E_FAIL;
use windows::Win32::Media::Audio::{
    AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_BUFFERFLAGS_TIMESTAMP_ERROR, AUDCLNT_SHAREMODE_SHARED,
    AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM, AUDCLNT_STREAMFLAGS_LOOPBACK,
    AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, AUDIOCLIENT_ACTIVATION_PARAMS,
    AUDIOCLIENT_ACTIVATION_PARAMS_0, AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
    AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS, ActivateAudioInterfaceAsync,
    IActivateAudioInterfaceAsyncOperation, IActivateAudioInterfaceCompletionHandler,
    IActivateAudioInterfaceCompletionHandler_Impl, IAudioCaptureClient, IAudioClient, IMMDevice,
    IMMDeviceEnumerator, MMDeviceEnumerator, PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE,
    VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK, WAVEFORMATEX, eCapture, eConsole, eRender,
};
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::Win32::System::Com::{
    BLOB, CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
};
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use windows::Win32::System::Variant::VT_BLOB;
use windows::core::{Error, HRESULT, IUnknown, Interface, Ref, Result, implement};

const POLL: Duration = Duration::from_millis(10);
/// How often to look for a new default device (headset plugged in, streaming sink, ...).
const DEVICE_CHECK: Duration = Duration::from_secs(1);

fn qpc_100ns() -> i64 {
    let (mut c, mut f) = (0i64, 0i64);
    // SAFETY: both calls only write the passed integers and cannot fail on supported Windows.
    unsafe {
        let _ = QueryPerformanceCounter(&mut c);
        let _ = QueryPerformanceFrequency(&mut f);
    }
    (i128::from(c) * 10_000_000 / i128::from(f.max(1))) as i64
}

fn device_id(d: &IMMDevice) -> String {
    // SAFETY: GetId returns a CoTaskMem string that we copy and free once.
    unsafe {
        let Ok(p) = d.GetId() else {
            return String::new();
        };
        let s = p.to_string().unwrap_or_default();
        CoTaskMemFree(Some(p.0 as *const _));
        s
    }
}

/// Why a session ended without an error.
type Over<'a> = dyn FnMut() -> bool + 'a;

/// Runs until `stop`; reopens the device after errors and when the default device or the game changes.
pub fn capture_audio(source: &Source, clock: &Clock, ring: &SharedAudio, stop: &AtomicBool) {
    // SAFETY: COM is initialised for this thread, which only ends with the capture.
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
    let mut last_err = String::new();
    let mut sep = Separation::default();
    while !stop.load(Ordering::Relaxed) {
        let r = match source {
            Source::Mic => device(false, clock, ring, &mut || stop.load(Ordering::Relaxed)),
            Source::Game { view, whole_pc } => game(view, whole_pc, &mut sep, clock, ring, stop),
        };
        match r {
            Ok(()) => last_err.clear(),
            Err(e) => {
                let e = e.to_string();
                if e != last_err {
                    crate::warn_!("audio: {e} (retrying)");
                    last_err = e;
                }
                let until = Instant::now() + Duration::from_secs(2);
                while Instant::now() < until && !stop.load(Ordering::Relaxed) {
                    std::thread::sleep(Duration::from_millis(50));
                }
            }
        }
    }
}

/// Can the game's sound be recorded on its own?
#[derive(Default)]
struct Separation {
    /// The game process the counts are for.
    pid: u32,
    /// Failed tries in a row for `pid`.
    fails: u32,
    /// This Windows cannot record a single process at all (before 10 2004).
    unsupported: bool,
}

/// Tries for one game process before its sound comes from the whole PC.
const SEPARATE_TRIES: u32 = 3;

fn game(
    view: &GameView,
    whole_pc: &AtomicBool,
    sep: &mut Separation,
    clock: &Clock,
    ring: &SharedAudio,
    stop: &AtomicBool,
) -> Result<()> {
    let pid = view.pid.load(Ordering::Relaxed);
    let mut over = || stop.load(Ordering::Relaxed) || view.pid.load(Ordering::Relaxed) != pid;
    if pid == PID_NONE {
        std::thread::sleep(Duration::from_millis(100));
        return Ok(());
    }
    if sep.pid != pid {
        // another game process: try to record it alone again
        (sep.pid, sep.fails) = (pid, 0);
        whole_pc.store(sep.unsupported, Ordering::Relaxed);
    }
    if pid == PID_ALL || whole_pc.load(Ordering::Relaxed) {
        return device(true, clock, ring, &mut over);
    }
    match process_client(pid) {
        Ok(client) => {
            sep.fails = 0;
            crate::info!("audio: recording process {pid} only");
            pump(&client, clock, ring, &mut over)
        }
        Err(e) => {
            if process_client(std::process::id()).is_err() {
                crate::warn_!(
                    "audio: this Windows cannot record one program ({e}), recording the whole PC"
                );
                sep.unsupported = true;
                whole_pc.store(true, Ordering::Relaxed);
                return Ok(());
            }
            sep.fails += 1;
            if sep.fails >= SEPARATE_TRIES {
                crate::warn_!(
                    "audio: cannot separate process {pid} ({e}, {} tries), recording the whole PC",
                    sep.fails
                );
                whole_pc.store(true, Ordering::Relaxed);
                return Ok(());
            }
            Err(e) // tried again in 2 s (the game may just have been starting or closing)
        }
    }
}

/// Can this Windows record a single process? (used by "Check my PC")
pub fn can_separate() -> std::result::Result<(), String> {
    // SAFETY: COM init for this thread; harmless if already done.
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
    process_client(std::process::id())
        .map(|_| ())
        .map_err(|e| e.to_string())
}

fn format() -> WAVEFORMATEX {
    let align = (CHANNELS * 2) as u16;
    WAVEFORMATEX {
        wFormatTag: 1, // PCM
        nChannels: CHANNELS as u16,
        nSamplesPerSec: RATE as u32,
        nAvgBytesPerSec: RATE as u32 * u32::from(align),
        nBlockAlign: align,
        wBitsPerSample: 16,
        cbSize: 0,
    }
}

const BUFFER_100NS: i64 = 5_000_000; // 500 ms

#[implement(IActivateAudioInterfaceCompletionHandler)]
struct Activated(Sender<()>);

impl IActivateAudioInterfaceCompletionHandler_Impl for Activated_Impl {
    fn ActivateCompleted(&self, _: Ref<IActivateAudioInterfaceAsyncOperation>) -> Result<()> {
        let _ = self.0.send(());
        Ok(())
    }
}

/// Loopback of one process and its children (Windows 10 2004+). An audio-engine feature: the
/// process itself is not touched.
fn process_client(pid: u32) -> Result<IAudioClient> {
    let mut params = Box::new(AUDIOCLIENT_ACTIVATION_PARAMS {
        ActivationType: AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
        Anonymous: AUDIOCLIENT_ACTIVATION_PARAMS_0 {
            ProcessLoopbackParams: AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS {
                TargetProcessId: pid,
                ProcessLoopbackMode: PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE,
            },
        },
    });
    // SAFETY: documented activation sequence. `prop` points at `params`, which outlives the call
    // (we wait for its completion); ManuallyDrop keeps Windows from freeing that memory.
    unsafe {
        let mut prop = ManuallyDrop::new(PROPVARIANT::default());
        {
            let p = &mut *prop.Anonymous.Anonymous;
            p.vt = VT_BLOB;
            p.Anonymous.blob = BLOB {
                cbSize: size_of::<AUDIOCLIENT_ACTIVATION_PARAMS>() as u32,
                pBlobData: std::ptr::from_mut(&mut *params).cast(),
            };
        }
        let (tx, rx) = channel();
        let handler: IActivateAudioInterfaceCompletionHandler = Activated(tx).into();
        let op = ActivateAudioInterfaceAsync(
            VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
            &IAudioClient::IID,
            Some(std::ptr::from_ref(&*prop)),
            &handler,
        )?;
        if rx.recv_timeout(Duration::from_secs(5)).is_err() {
            // Windows may still read the parameters later: leak them instead of freeing
            std::mem::forget(params);
            return Err(E_FAIL.into());
        }
        let mut hr = HRESULT(0);
        let mut unk: Option<IUnknown> = None;
        op.GetActivateResult(&mut hr, &mut unk)?;
        hr.ok()?;
        let client: IAudioClient = unk.ok_or(Error::from(E_FAIL))?.cast()?;
        client.Initialize(
            AUDCLNT_SHAREMODE_SHARED,
            AUDCLNT_STREAMFLAGS_LOOPBACK
                | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM
                | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
            BUFFER_100NS,
            0,
            &format(),
            None,
        )?;
        Ok(client)
    }
}

/// The default device until `over`, a changed default device, or an error.
/// `playback`: everything the PC plays; otherwise the microphone.
fn device(playback: bool, clock: &Clock, ring: &SharedAudio, over: &mut Over) -> Result<()> {
    let flow = if playback { eRender } else { eCapture };
    // SAFETY: standard WASAPI sequence, objects released by the wrappers.
    unsafe {
        let en: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let dev = en.GetDefaultAudioEndpoint(flow, eConsole)?;
        let id = device_id(&dev);
        let client: IAudioClient = dev.Activate(CLSCTX_ALL, None)?;
        let mut flags =
            AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
        if playback {
            flags |= AUDCLNT_STREAMFLAGS_LOOPBACK;
        }
        client.Initialize(
            AUDCLNT_SHAREMODE_SHARED,
            flags,
            BUFFER_100NS,
            0,
            &format(),
            None,
        )?;
        crate::info!(
            "audio: recording the default {}",
            if playback {
                "playback device"
            } else {
                "microphone"
            }
        );
        let mut checked = Instant::now();
        pump(&client, clock, ring, &mut || {
            if over() {
                return true;
            }
            if checked.elapsed() < DEVICE_CHECK {
                return false;
            }
            checked = Instant::now();
            let changed = en
                .GetDefaultAudioEndpoint(flow, eConsole)
                .map_or(true, |d| device_id(&d) != id);
            if changed {
                crate::info!("audio: default device changed");
            }
            changed
        })
    }
}

/// Move packets into the ring until `over`.
fn pump(client: &IAudioClient, clock: &Clock, ring: &SharedAudio, over: &mut Over) -> Result<()> {
    // SAFETY: standard WASAPI capture loop. `data` is valid for `frames` frames of the format
    // passed to Initialize until ReleaseBuffer; it is copied before that.
    unsafe {
        let cap: IAudioCaptureClient = client.GetService()?;
        client.Start()?;
        while !over() {
            while cap.GetNextPacketSize()? > 0 {
                let mut data = std::ptr::null_mut::<u8>();
                let (mut frames, mut flags, mut qpc) = (0u32, 0u32, 0u64);
                cap.GetBuffer(&mut data, &mut frames, &mut flags, None, Some(&mut qpc))?;
                let n = frames as usize * CHANNELS;
                let silent = flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0;
                let samples = if silent || data.is_null() {
                    vec![0i16; n]
                } else {
                    std::slice::from_raw_parts(data.cast::<i16>(), n).to_vec()
                };
                cap.ReleaseBuffer(frames)?;
                let bad_ts = flags & AUDCLNT_BUFFERFLAGS_TIMESTAMP_ERROR.0 as u32 != 0;
                let age_us = if bad_ts || qpc == 0 {
                    i64::from(frames) * 1_000_000 / RATE
                } else {
                    (qpc_100ns() - qpc as i64) / 10
                };
                let start_us = clock.now_ms() * 1000 - age_us;
                with_ring(ring, |r| r.push(start_us, samples));
            }
            std::thread::sleep(POLL);
        }
        let _ = client.Stop();
        Ok(())
    }
}
