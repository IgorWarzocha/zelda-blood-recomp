//! Playback stream for one mixer. `output_open`, `sdl_pull`, and `ring_pull`.
//!
//! The stream stays paused until [`Host::subsystem_ready`](crate::Host::subsystem_ready).
//! `TOTK_AUDIO=none` and `TOTK_AUDIO_OFF` keep the mix silent. The callback stamps
//! [`monotonic_ns`], which is the clock [`crate::Mixer::pace`] compares against.

#![allow(unsafe_code)]

use std::ffi::CStr;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

use sdl3_sys::audio::{
    SDL_AUDIO_DEVICE_DEFAULT_PLAYBACK, SDL_AUDIO_F32, SDL_AudioSpec, SDL_AudioStream,
    SDL_DestroyAudioStream, SDL_GetAudioDeviceFormat, SDL_GetAudioDeviceName,
    SDL_GetAudioStreamDevice, SDL_OpenAudioDeviceStream, SDL_PutAudioStreamData,
    SDL_ResumeAudioStreamDevice,
};
use sdl3_sys::hints::{
    SDL_GetHint, SDL_HINT_AUDIO_DEVICE_SAMPLE_FRAMES, SDL_HINT_DEFAULT, SDL_ResetHint,
    SDL_SetHintWithPriority,
};

use crate::Host;
use crate::host::sdl_error;
use crate::mixer::RING_FRAMES;

const SLACK_MS: u64 = 40;

pub fn monotonic_ns() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_nanos() as u64
}

struct Ring {
    samples: Vec<f32>,
    ready: bool,
    callback_epoch: u32,
    report_ns: u64,
    stats: OutputStats,
}

// Written under the existing ring lock. Never print or allocate on the callback.
#[derive(Default)]
struct OutputStats {
    produced: u64,
    requested: u64,
    delivered: u64,
    prefill_missing: u64,
    underruns: u64,
    missing: u64,
    skipped: u64,
    rejected: u64,
    nonzero: u64,
    overunity: u64,
    nonfinite: u64,
    peak: f32,
}

struct Shared {
    ring: Mutex<Ring>,
    wr: AtomicU64,
    rd: AtomicU64,
    pulled_ns: AtomicU64,
    callback_gap_ns: AtomicU64,
    playing: AtomicBool,
    flush_until: AtomicU64,
    stop_epoch: AtomicU32,
    frame: i32,
    prefill: i32,
    target: AtomicI32,
    rate: i32,
}

/// One SDL playback stream. Destroying it closes the device and waits for the callback.
pub struct Playback {
    stream: *mut SDL_AudioStream,
    shared: std::sync::Arc<Shared>,
    user: *const Shared,
}

// Safety: the stream pointer is owned here. SDL_DestroyAudioStream is safe from any thread,
// and the callback only touches `Shared`. `&self` methods do not dereference `stream`.
unsafe impl Send for Playback {}
unsafe impl Sync for Playback {}

pub struct Opened {
    pub playback: std::sync::Arc<Playback>,
    pub target: i32,
    pub period: i32,
    pub stall_ns: u64,
}

pub fn open(rate: i32, frame: i32, prefill: i32, playing: bool) -> Option<Opened> {
    if rate <= 0 || frame <= 0 || !Host::subsystem_ready() || disabled() {
        if disabled() {
            eprintln!("audio: TOTK_AUDIO=none: mixing without a device");
        }
        return None;
    }
    let shared = std::sync::Arc::new(Shared {
        ring: Mutex::new(Ring {
            samples: vec![0.0; RING_FRAMES * 2],
            ready: false,
            callback_epoch: 0,
            report_ns: monotonic_ns(),
            stats: OutputStats::default(),
        }),
        wr: AtomicU64::new(0),
        rd: AtomicU64::new(0),
        pulled_ns: AtomicU64::new(0),
        callback_gap_ns: AtomicU64::new(0),
        playing: AtomicBool::new(playing),
        flush_until: AtomicU64::new(0),
        stop_epoch: AtomicU32::new(0),
        frame,
        prefill,
        target: AtomicI32::new(frame * prefill),
        rate,
    });
    let user = std::sync::Arc::into_raw(std::sync::Arc::clone(&shared));
    let spec = SDL_AudioSpec {
        format: SDL_AUDIO_F32,
        channels: 2,
        freq: rate,
    };
    // Safety: `user` is an Arc that stays alive until this stream is destroyed.
    // The spec is a local record. The callback only reads that Arc.
    let stream = unsafe {
        SDL_OpenAudioDeviceStream(
            SDL_AUDIO_DEVICE_DEFAULT_PLAYBACK,
            &spec,
            Some(callback),
            user.cast_mut().cast(),
        )
    };
    if stream.is_null() {
        eprintln!(
            "audio: no output device ({}): mixing without sound",
            sdl_error()
        );
        drop(unsafe { std::sync::Arc::from_raw(user) });
        return None;
    }
    let stream = align_period(stream, &spec, user, frame);
    if stream.is_null() {
        drop(unsafe { std::sync::Arc::from_raw(user) });
        return None;
    }
    let playback = Playback {
        stream,
        shared,
        user,
    };
    let (period, target, stall_ns) = playback.timing(frame, prefill, rate);
    playback.shared.target.store(target, Ordering::Release);
    // Safety: the stream was just opened and is still paused. Resume starts the callback.
    if unsafe { !SDL_ResumeAudioStreamDevice(stream) } {
        eprintln!(
            "audio: starting the output failed ({}): mixing without sound",
            sdl_error()
        );
        drop(playback);
        return None;
    }
    let name = device_name(stream);
    eprintln!(
        "audio: SDL device '{name}' opened, {rate} Hz stereo float, prefill {} ms, device period {period} frames; the device paces rendering at {:.1} ms queued",
        prefill * 5,
        target as f64 * 1000.0 / rate as f64
    );
    Some(Opened {
        playback: std::sync::Arc::new(playback),
        target,
        period,
        stall_ns,
    })
}

impl Playback {
    pub fn push(&self, interleaved: &[f32]) {
        let frames = interleaved.len() / 2;
        if frames == 0 {
            return;
        }
        let wr = self.shared.wr.load(Ordering::Acquire);
        let rd = self.shared.rd.load(Ordering::Acquire);
        let mut ring = lock(&self.shared.ring);
        if wr + frames as u64 - rd > RING_FRAMES as u64 {
            ring.stats.rejected += frames as u64;
            return;
        }
        ring.stats.produced += frames as u64;
        for &sample in interleaved {
            if !sample.is_finite() {
                ring.stats.nonfinite += 1;
            } else {
                ring.stats.peak = ring.stats.peak.max(sample.abs());
                ring.stats.overunity += u64::from(sample.abs() > 1.0);
            }
        }
        for index in 0..frames {
            let slot = ((wr + index as u64) % RING_FRAMES as u64) as usize;
            ring.samples[2 * slot] = interleaved[2 * index];
            ring.samples[2 * slot + 1] = interleaved[2 * index + 1];
        }
        self.shared.wr.store(wr + frames as u64, Ordering::Release);
        let now = monotonic_ns();
        let elapsed = now.saturating_sub(ring.report_ns);
        if elapsed >= 5_000_000_000 {
            let stats = std::mem::take(&mut ring.stats);
            ring.report_ns = now;
            drop(ring);
            let seconds = elapsed as f64 / 1e9;
            eprintln!(
                "audio: output interval={seconds:.3}s produced_hz={:.0} requested_hz={:.0} delivered_hz={:.0} queued={} callback_gap_max_ms={:.2} underruns={} missing={} prefill_silence={} skipped={} rejected={} nonzero={} peak={:.3} overunity_samples={} nonfinite_samples={}",
                stats.produced as f64 / seconds,
                stats.requested as f64 / seconds,
                stats.delivered as f64 / seconds,
                self.queued(),
                self.shared.callback_gap_ns.swap(0, Ordering::Relaxed) as f64 / 1e6,
                stats.underruns,
                stats.missing,
                stats.prefill_missing,
                stats.skipped,
                stats.rejected,
                stats.nonzero,
                stats.peak,
                stats.overunity,
                stats.nonfinite,
            );
        }
    }

    pub fn set_running(&self, running: bool) {
        if !running {
            let wr = self.shared.wr.load(Ordering::Acquire);
            self.shared.flush_until.store(wr, Ordering::Release);
            self.shared.stop_epoch.fetch_add(1, Ordering::Release);
        }
        self.shared.playing.store(running, Ordering::Release);
    }

    pub fn queued(&self) -> u64 {
        let wr = self.shared.wr.load(Ordering::Acquire);
        let rd = self.shared.rd.load(Ordering::Acquire);
        wr.saturating_sub(rd)
    }

    pub fn pulled_ns(&self) -> u64 {
        self.shared.pulled_ns.load(Ordering::Acquire)
    }

    fn timing(&self, frame: i32, prefill: i32, rate: i32) -> (i32, i32, u64) {
        let mut spec = SDL_AudioSpec::default();
        let mut period = 0;
        let device = unsafe { SDL_GetAudioStreamDevice(self.stream) };
        if unsafe { !SDL_GetAudioDeviceFormat(device, &mut spec, &mut period) } || period <= 0 {
            period = frame;
        }
        let mut target = if frame * prefill > 2 * period {
            frame * prefill
        } else {
            2 * period
        };
        if target > RING_FRAMES as i32 / 2 {
            target = RING_FRAMES as i32 / 2;
        }
        let period_ns = period as u64 * 1_000_000_000 / rate as u64;
        let stall_ns = (4 * period_ns).max(50_000_000);
        (period, target, stall_ns)
    }
}

impl std::fmt::Debug for Playback {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("playback")
    }
}

impl Drop for Playback {
    fn drop(&mut self) {
        // Safety: this is the last owner of the stream. Destroy waits for the callback,
        // then the extra Arc given to SDL is released.
        unsafe {
            SDL_DestroyAudioStream(self.stream);
            drop(std::sync::Arc::from_raw(self.user));
        }
        self.stream = std::ptr::null_mut();
    }
}

unsafe extern "C" fn callback(
    userdata: *mut std::ffi::c_void,
    stream: *mut SDL_AudioStream,
    additional: std::ffi::c_int,
    _total: std::ffi::c_int,
) {
    unsafe {
        if userdata.is_null() {
            return;
        }
        let shared = &*userdata.cast::<Shared>();
        let now = monotonic_ns();
        let previous = shared.pulled_ns.swap(now, Ordering::AcqRel);
        if previous != 0 {
            shared
                .callback_gap_ns
                .fetch_max(now.saturating_sub(previous), Ordering::Relaxed);
        }
        let mut left = additional;
        while left > 0 {
            let mut frames = left / 8;
            if frames == 0 {
                break;
            }
            if frames > 1024 {
                frames = 1024;
            }
            let mut tmp = [0f32; 2048];
            pull(shared, &mut tmp[..frames as usize * 2]);
            let bytes = frames * 8;
            if !SDL_PutAudioStreamData(stream, tmp.as_ptr().cast(), bytes) {
                break;
            }
            left -= bytes;
        }
    }
}

fn pull(shared: &Shared, out: &mut [f32]) {
    let frames = out.len() / 2;
    let mut ring = lock(&shared.ring);
    let epoch = shared.stop_epoch.load(Ordering::Acquire);
    let mut rd = shared.rd.load(Ordering::Acquire);
    let wr = shared.wr.load(Ordering::Acquire);
    if epoch != ring.callback_epoch {
        let until = shared.flush_until.load(Ordering::Acquire);
        if until > rd {
            rd = until.min(wr);
            shared.rd.store(rd, Ordering::Release);
        }
        ring.callback_epoch = epoch;
        ring.ready = false;
    }
    let mut have = wr.saturating_sub(rd);
    if !shared.playing.load(Ordering::Acquire) {
        out.fill(0.0);
        ring.ready = false;
        shared.rd.store(wr, Ordering::Release);
        return;
    }
    ring.stats.requested += frames as u64;
    let mut prefill = shared.frame.max(0) as u64 * shared.prefill.max(0) as u64;
    if prefill < frames as u64 {
        prefill = frames as u64;
    }
    if prefill > RING_FRAMES as u64 {
        prefill = RING_FRAMES as u64;
    }
    if !ring.ready {
        if have < prefill {
            ring.stats.prefill_missing += frames as u64;
            out.fill(0.0);
            return;
        }
        ring.ready = true;
    }
    let keep = prefill.max(shared.target.load(Ordering::Acquire).max(0) as u64) + frames as u64;
    let slack = shared.rate.max(0) as u64 * SLACK_MS / 1000;
    if have > keep + slack {
        ring.stats.skipped += have - keep;
        rd = wr - keep;
        have = keep;
    }
    let count = frames.min(have as usize);
    ring.stats.delivered += count as u64;
    for index in 0..count {
        let slot = ((rd + index as u64) % RING_FRAMES as u64) as usize;
        out[2 * index] = ring.samples[2 * slot];
        out[2 * index + 1] = ring.samples[2 * slot + 1];
        ring.stats.nonzero += u64::from(out[2 * index] != 0.0 || out[2 * index + 1] != 0.0);
    }
    if count < frames {
        ring.stats.underruns += 1;
        ring.stats.missing += (frames - count) as u64;
        out[2 * count..].fill(0.0);
        ring.ready = false;
    }
    shared.rd.store(rd + count as u64, Ordering::Release);
}

fn lock(ring: &Mutex<Ring>) -> std::sync::MutexGuard<'_, Ring> {
    ring.lock().unwrap_or_else(|poison| poison.into_inner())
}

/// A period with a remainder against the renderer block clicks at each block
/// edge: PipeWire's 1024-frame period against a 240-frame block, and a Windows
/// laptop period of 1024 against a block that divides 480. Reopen asking for
/// one block per period. A preset `SDL_AUDIO_DEVICE_SAMPLE_FRAMES`, including
/// the environment variable, is left as set. The hint this reopen sets is
/// cleared after that open returns, so a later renderer does not see it as
/// preset. The driver may keep its period. If the reopen does not open, the
/// hint is already clear and the original period is opened again.
fn align_period(
    stream: *mut SDL_AudioStream,
    spec: &SDL_AudioSpec,
    user: *const Shared,
    frame: i32,
) -> *mut SDL_AudioStream {
    let mut opened = SDL_AudioSpec::default();
    let mut period = 0;
    // Safety: the stream is open and still paused. The hint name is SDL's
    // static string. SDL copies the sample-frame text before returning.
    let device = unsafe { SDL_GetAudioStreamDevice(stream) };
    let opened_ok = unsafe { SDL_GetAudioDeviceFormat(device, &mut opened, &mut period) };
    let hinted = unsafe { !SDL_GetHint(SDL_HINT_AUDIO_DEVICE_SAMPLE_FRAMES).is_null() };
    if frame <= 0 || !opened_ok || period <= 0 || period % frame == 0 || hinted {
        return stream;
    }
    let Ok(frames) = std::ffi::CString::new(frame.to_string()) else {
        return stream;
    };
    unsafe {
        SDL_SetHintWithPriority(
            SDL_HINT_AUDIO_DEVICE_SAMPLE_FRAMES,
            frames.as_ptr(),
            SDL_HINT_DEFAULT,
        );
        SDL_DestroyAudioStream(stream);
        let reopened = SDL_OpenAudioDeviceStream(
            SDL_AUDIO_DEVICE_DEFAULT_PLAYBACK,
            spec,
            Some(callback),
            user.cast_mut().cast(),
        );
        // The open has read the hint. Clear only the value this function set
        // (`hinted` was false) before returning or opening the fallback.
        SDL_ResetHint(SDL_HINT_AUDIO_DEVICE_SAMPLE_FRAMES);
        if !reopened.is_null() {
            eprintln!(
                "audio: the device opened with a {period}-frame period, with a remainder against {frame}: reopened asking for {frame} (ok)"
            );
            return reopened;
        }
        let failed = sdl_error();
        let restored = SDL_OpenAudioDeviceStream(
            SDL_AUDIO_DEVICE_DEFAULT_PLAYBACK,
            spec,
            Some(callback),
            user.cast_mut().cast(),
        );
        let status = if restored.is_null() {
            format!("restore failed: {}", sdl_error())
        } else {
            String::from("kept the original period")
        };
        eprintln!(
            "audio: the device opened with a {period}-frame period, with a remainder against {frame}: reopen asking for {frame} failed ({failed}); {status}"
        );
        restored
    }
}

fn disabled() -> bool {
    matches!(std::env::var("TOTK_AUDIO").as_deref(), Ok("none"))
        || std::env::var_os("TOTK_AUDIO_OFF").is_some()
}

fn device_name(stream: *mut SDL_AudioStream) -> String {
    let ptr = unsafe { SDL_GetAudioDeviceName(SDL_GetAudioStreamDevice(stream)) };
    if ptr.is_null() {
        return String::from("?");
    }
    unsafe { CStr::from_ptr(ptr) }
        .to_string_lossy()
        .into_owned()
}
