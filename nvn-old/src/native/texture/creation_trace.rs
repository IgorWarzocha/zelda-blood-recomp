//! Bounded guest allocation provenance; no texture or replay state is retained.
use super::Runtime;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

const LIMIT: usize = 512;

impl Runtime {
    pub(super) fn trace_texture_creation(&self, cpu: &cpu::Cpu, serial: u64) {
        static ENABLED: OnceLock<bool> = OnceLock::new();
        static RECORDS: AtomicUsize = AtomicUsize::new(0);
        if !ENABLED.get_or_init(|| {
            std::env::var_os("ZELDA_SCENE_ALLOCATION_TRACE").is_some_and(|value| value == "1")
        }) {
            return;
        }
        let Some(texture) = self.shared.textures.get(&serial) else {
            return;
        };
        let desc = &texture.desc;
        if desc.target != 1
            || !matches!(desc.format, 52 | 63)
            || desc.flags != 8
            || desc.width != 1920
            || desc.height != 1080
            || desc.depth != 1
            || desc.levels != 1
            || desc.samples != 0
        {
            return;
        }
        let Ok(record) = RECORDS.try_update(Relaxed, Relaxed, |count| {
            (count < LIMIT).then_some(count + 1)
        }) else {
            return;
        };
        let (frames, frame_end) = self.creation_frames(cpu.x[29]);
        eprintln!(
            "nvn.scene_allocation record={} serial={} object={:#x} builder={:#x} desc={:?} storage={:#x} pool={:#x} pc={:#x} lr={:#x} fp={:#x} sp={:#x} frames_hex={:x?} frame_end={:?}",
            record + 1,
            serial,
            cpu.x[0],
            cpu.x[1],
            desc,
            texture.storage,
            texture.pool,
            cpu.pc,
            cpu.x[30],
            cpu.x[29],
            cpu.sp,
            frames,
            frame_end,
        );
        if record + 1 == LIMIT {
            eprintln!(
                "nvn.scene_allocation budget_exhausted records={LIMIT}; subsequent matching creations omitted"
            );
        }
    }

    fn creation_frames(&self, mut fp: u64) -> (Vec<(u64, u64)>, String) {
        let mut frames = Vec::new();
        for _ in 0..8 {
            if fp == 0 {
                return (frames, "null frame link".into());
            }
            if fp >= memory::ADDRESS_LIMIT || fp & 7 != 0 {
                return (frames, format!("invalid guest frame pointer {fp:#x}"));
            }
            if frames.iter().any(|&(seen, _)| seen == fp) {
                return (frames, format!("frame cycle at {fp:#x}"));
            }
            let bytes = match self.read(fp, 16) {
                Ok(bytes) => bytes,
                Err(error) => return (frames, format!("frame read at {fp:#x}: {error:?}")),
            };
            let next = u64::from_le_bytes(bytes[..8].try_into().unwrap());
            let lr = u64::from_le_bytes(bytes[8..].try_into().unwrap());
            frames.push((fp, lr));
            fp = next;
        }
        (frames, "8-frame capture limit".into())
    }
}
