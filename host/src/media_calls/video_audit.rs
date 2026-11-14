//! Bounded CPU decoder observations. ZELDA_VIDEO_AUDIT_PATH does not enable GPU
//! auditing or readbacks. The legacy shared GPU-audit opt-in remains supported.
mod frame_dump;
use super::video::fault;
use crate::fault::BootFault;
use frame_dump::FrameDump;
use std::{
    collections::HashMap,
    fs::{File, OpenOptions},
    io::Write,
    os::unix::fs::OpenOptionsExt,
    sync::{Arc, Mutex, MutexGuard},
    time::{Duration, Instant},
};

pub(super) type Shared = Arc<Mutex<Audit>>;

pub(super) fn lock(audit: &Shared) -> Result<MutexGuard<'_, Audit>, BootFault> {
    audit.lock().map_err(|_| fault("video audit lock poisoned"))
}

pub(super) fn begin(
    audit: &Option<Shared>,
    phase: Phase,
    decoder: u64,
) -> Result<Option<u8>, BootFault> {
    match audit {
        Some(audit) => Ok(lock(audit)?.begin(phase, decoder)),
        None => Ok(None),
    }
}

/// Codec state captured under its owner, written after that owner is released.
pub(super) struct CodecObservation {
    key: u64,
    kind: audio::codec::Kind,
    sequence: u32,
    width: u16,
    height: u16,
    filled: usize,
    output: String,
}

impl CodecObservation {
    pub(super) fn new(decoder: &audio::codec::VideoDecoder, output: Option<u32>) -> Self {
        let output = output.map_or_else(
            || "output_slot=na output_sequence=na output_pts_ns=na output_size=na".to_owned(),
            |index| {
                let slot = &decoder.slots[index as usize];
                if slot.state == audio::codec::SlotState::Filled {
                    format!("output_slot={index} output_state={:?} output_sequence={} output_pts_ns={} output_size={}x{}", slot.state, slot.sequence, slot.pts_ns, slot.width, slot.height)
                } else {
                    format!("output_slot={index} output_state={:?} output_sequence={} output_pts_ns=na output_size=na", slot.state, slot.sequence)
                }
            },
        );
        Self {
            key: decoder.key,
            kind: decoder.kind,
            sequence: decoder.sequence(),
            width: decoder.width,
            height: decoder.height,
            filled: decoder
                .slots
                .iter()
                .filter(|slot| slot.state == audio::codec::SlotState::Filled)
                .count(),
            output,
        }
    }
}

const MAX_RECORDS: usize = 256;
const MAX_IMAGE_RECORDS: usize = 64;
const MAX_PHASE_RECORDS: usize = 192;
const MAX_PHASE_PER_DECODER: u8 = 8;

#[derive(Clone, Copy, Eq, Hash, PartialEq)]
pub(super) enum Phase {
    Submit,
    Acquire,
    CopyNv12,
}

impl Phase {
    fn name(self) -> &'static str {
        match self {
            Self::Submit => "submit_codec_pump_pack",
            Self::Acquire => "acquire_codec_pump_pack",
            Self::CopyNv12 => "read_nv12_two_plane_copy",
        }
    }
}

pub(super) struct Audit {
    file: File,
    started: Instant,
    after_ms: u64,
    reads: HashMap<u64, u8>,
    phases: HashMap<(u64, Phase), u8>,
    last_copy_sample: HashMap<u64, Instant>,
    phase_records: usize,
    image_records: usize,
    records: usize,
    frame_dump: Option<FrameDump>,
}

impl Audit {
    pub(super) fn from_env() -> Result<Option<Self>, BootFault> {
        let frame_dump = FrameDump::from_env()?;
        let independent_path = std::env::var_os("ZELDA_VIDEO_AUDIT_PATH");
        let shared = std::env::var_os("ZELDA_GPU_AUDIT_READ_IMAGES").as_deref()
            == Some(std::ffi::OsStr::new("1"));
        if independent_path.is_none() && !shared {
            if frame_dump.is_some() {
                return Err(fault(
                    "ZELDA_VIDEO_FRAME_DUMP_PATH requires ZELDA_VIDEO_AUDIT_PATH or shared GPU image auditing",
                ));
            }
            return Ok(None);
        }
        let path = if let Some(path) = independent_path {
            path
        } else {
            let mut path = std::env::var_os("ZELDA_GPU_AUDIT_PATH")
                .ok_or_else(|| fault("shared video audit requires ZELDA_GPU_AUDIT_PATH"))?;
            path.push(".video");
            path
        };
        let after_ms = std::env::var_os("ZELDA_VIDEO_AUDIT_AFTER_MS")
            .or_else(|| std::env::var_os("ZELDA_GPU_AUDIT_AFTER_MS"))
            .map(|value| {
                value
                    .to_str()
                    .and_then(|value| value.parse::<u64>().ok())
                    .ok_or_else(|| fault("video audit delay must be unsigned milliseconds"))
            })
            .transpose()?
            .unwrap_or(0);
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)
            .map_err(|error| fault(format!("video audit create-new {path:?}: {error}")))?;
        writeln!(file, "video-audit-v2 after_ms={after_ms} max_reads_per_decoder=4 max_image_records={MAX_IMAGE_RECORDS} max_phase_samples_per_decoder={MAX_PHASE_PER_DECODER} max_phase_records={MAX_PHASE_RECORDS} max_records={MAX_RECORDS} origin=video_State_initialization t_us=record_wall_time elapsed_us=CPU_wall_duration submit_acquire=decoder_method_including_codec_pump_and_I420_NV12_packing_if_performed excludes=packet_guest_read_state_lock_wait_scheduler_wake_fence_output_writes copy=both_plane_copy_including_MemoryMutex_and_guest_writes copy_excludes=histogram_stats filled_after=slot_occupancy_not_decoded_frame_count unavailable=na stats=actual_decoded_full_frame_before_crop destinations=successful_NV12_copy_arguments not_GPU_transfer_or_pacing_proof")
            .map_err(|error| fault(format!("video audit header: {error}")))?;
        Ok(Some(Self {
            file,
            started: Instant::now(),
            after_ms,
            reads: HashMap::new(),
            phases: HashMap::new(),
            last_copy_sample: HashMap::new(),
            phase_records: 0,
            image_records: 0,
            records: 0,
            frame_dump,
        }))
    }

    pub(super) fn begin(&mut self, phase: Phase, decoder: u64) -> Option<u8> {
        if self.records >= MAX_RECORDS || self.phase_records >= MAX_PHASE_RECORDS {
            return None;
        }
        if self.phases.get(&(decoder, phase)).copied().unwrap_or(0) >= MAX_PHASE_PER_DECODER {
            return None;
        }
        if self.started.elapsed().as_millis() < u128::from(self.after_ms) {
            return None;
        }
        // Spread frame-cadence observations across the benchmark's final
        // window instead of mistaking one short burst for sustained FPS.
        if phase == Phase::CopyNv12 {
            if self
                .last_copy_sample
                .get(&decoder)
                .is_some_and(|last| last.elapsed() < Duration::from_secs(2))
            {
                return None;
            }
            self.last_copy_sample.insert(decoder, Instant::now());
        }
        let sample = self.phases.entry((decoder, phase)).or_default();
        *sample += 1;
        self.phase_records += 1;
        self.records += 1;
        Some(*sample)
    }

    pub(super) fn codec<T: std::fmt::Debug>(
        &mut self,
        phase: Phase,
        sample: u8,
        elapsed: Duration,
        decoder: &CodecObservation,
        packet: Option<(usize, i64, bool)>,
        result: &Result<T, audio::Error>,
    ) -> Result<(), BootFault> {
        let packet = packet.map_or_else(
            || "packet_bytes=na packet_pts_ns=na packet_eos=na".to_owned(),
            |(bytes, pts, end)| {
                format!("packet_bytes={bytes} packet_pts_ns={pts} packet_eos={end}")
            },
        );
        let filled = decoder.filled;
        let output = &decoder.output;
        writeln!(self.file, "t_us={} operation={} sample={sample} decoder={:#x} kind={:?} elapsed_us={} next_sequence={} configured_size={}x{} filled_after={filled} {packet} {output} result={result:?}", self.started.elapsed().as_micros(), phase.name(), decoder.key, decoder.kind, elapsed.as_micros(), decoder.sequence, decoder.width, decoder.height)
            .map_err(|error| fault(format!("video audit phase write: {error}")))
    }

    pub(super) fn copied(
        &mut self,
        sample: u8,
        elapsed: Duration,
        decoder: u64,
        index: usize,
        slot: &audio::codec::Slot,
        args: &[u64],
        result: &Result<(), BootFault>,
    ) -> Result<(), BootFault> {
        writeln!(self.file, "t_us={} operation={} sample={sample} decoder={decoder:#x} elapsed_us={} output_slot={index} pool={:#x} sequence={} packet_bytes=na pts_ns={} size={}x{} args={args:x?} result={result:?}", self.started.elapsed().as_micros(), Phase::CopyNv12.name(), elapsed.as_micros(), slot.pool, slot.sequence, slot.pts_ns, slot.width, slot.height)
            .map_err(|error| fault(format!("video audit copy write: {error}")))
    }

    pub(super) fn observe(
        &mut self,
        decoder: u64,
        slot: &audio::codec::Slot,
        args: &[u64],
        nonblank: bool,
    ) -> Result<(), BootFault> {
        // The first meaningful picture may follow many real black fade frames.
        // Histogram sampling limits must not consume this separate one-shot.
        if nonblank && self.started.elapsed().as_millis() >= u128::from(self.after_ms) {
            if let Some(dump) = &mut self.frame_dump {
                dump.capture(decoder, slot, args)?;
            }
        }
        if self.records >= MAX_RECORDS || self.image_records >= MAX_IMAGE_RECORDS {
            return Ok(());
        }
        if self.reads.get(&decoder).copied().unwrap_or(0) >= 4 {
            return Ok(());
        }
        if self.started.elapsed().as_millis() < u128::from(self.after_ms) {
            return Ok(());
        }
        let reads = self.reads.entry(decoder).or_default();
        *reads += 1;
        self.image_records += 1;
        self.records += 1;
        let y_len = usize::from(slot.width) * usize::from(slot.height);
        let y = slot
            .nv12
            .get(..y_len)
            .ok_or_else(|| fault("video audit truncated Y plane"))?;
        let uv = slot
            .nv12
            .get(y_len..)
            .ok_or_else(|| fault("video audit truncated UV plane"))?;
        writeln!(self.file, "t_us={} decoder={decoder:#x} read={} pool={:#x} sequence={} pts_ns={} size={}x{} args={args:x?} Y={} U={} V={}", self.started.elapsed().as_micros(), *reads, slot.pool, slot.sequence, slot.pts_ns, slot.width, slot.height, stats(y, 0, 1), stats(uv, 0, 2), stats(uv, 1, 2))
            .map_err(|error| fault(format!("video audit write: {error}")))
    }

    pub(super) fn wants_frame(&self) -> bool {
        self.frame_dump.as_ref().is_some_and(|dump| dump.pending())
    }
}

fn stats(bytes: &[u8], offset: usize, stride: usize) -> String {
    let mut histogram = [0usize; 256];
    for &byte in bytes.iter().skip(offset).step_by(stride) {
        histogram[usize::from(byte)] += 1;
    }
    let min = histogram.iter().position(|&n| n != 0);
    let max = histogram.iter().rposition(|&n| n != 0);
    let mut dominant: Vec<_> = histogram
        .into_iter()
        .enumerate()
        .filter(|(_, n)| *n != 0)
        .collect();
    dominant.sort_unstable_by_key(|&(value, count)| (std::cmp::Reverse(count), value));
    dominant.truncate(4);
    format!("min={min:?},max={max:?},dominant={dominant:?}")
}
