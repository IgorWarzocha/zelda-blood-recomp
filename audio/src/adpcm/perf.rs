//! Replay captured real decoder calls through the normal GuestMemory,
//! AddressSpace checks, mutex and process_vm_readv boundary.
use super::{
    Memory, Reads,
    capture::{Workload, decode},
};
use crate::{Error, GuestMemory};
use memory::{AddressSpace, GuestAddr, PAGE_SIZE, Range, SvcResult};
use std::{
    cell::Cell,
    path::Path,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

struct CapturedMemory {
    memory: GuestMemory,
    regions: Vec<(u64, Vec<u8>)>,
    calls: Cell<u64>,
    readv_calls: Cell<u64>,
    bytes: Cell<u64>,
}

impl CapturedMemory {
    fn open(work: &Workload) -> Result<Self, String> {
        let mut regions = work.regions.clone();
        regions.sort_by_key(|region| region.0);
        let mut merged: Vec<(u64, Vec<u8>)> = Vec::new();
        for (address, bytes) in regions {
            if let Some((base, data)) = merged.last_mut() {
                let end = *base + data.len() as u64;
                if address <= end {
                    let offset = (address - *base) as usize;
                    let common = bytes.len().min(data.len() - offset);
                    if data[offset..offset + common] != bytes[..common] {
                        return Err(
                            "captured memory changed within tick; immutable replay refused".into(),
                        );
                    }
                    data.extend_from_slice(&bytes[common..]);
                    continue;
                }
            }
            merged.push((address, bytes));
        }
        let mut pages: Vec<(u64, u64)> = Vec::new();
        for (address, bytes) in &merged {
            let start = address & !(PAGE_SIZE - 1);
            let end = address
                .checked_add(bytes.len() as u64)
                .and_then(|end| end.checked_add(PAGE_SIZE - 1))
                .ok_or("capture page interval wraps")?
                & !(PAGE_SIZE - 1);
            if let Some(previous) = pages.last_mut().filter(|p| start <= p.1) {
                previous.1 = previous.1.max(end);
            } else {
                pages.push((start, end));
            }
        }
        // Reserve the ordinary VM layout without loading/executing game code.
        // This empty module window only bootstraps the memory manager: every
        // byte the decoder reads must still belong to captured regions below.
        let mut space = AddressSpace::default();
        space
            .reserve(
                &[Range {
                    base: memory::MODULE_WINDOW_BASE,
                    size: PAGE_SIZE,
                }],
                None,
                0,
            )
            .map_err(|e| format!("capture address-space reservation: {e:?}"))?;
        let layout = space
            .layout()
            .map_err(|e| format!("capture VM layout: {e:?}"))?;
        let mut heap_end = layout.heap.base.get();
        for &(start, end) in &pages {
            if start >= layout.heap.base.get() && end <= layout.heap.base.get() + layout.heap.size {
                heap_end = heap_end.max(end);
            } else if start >= layout.alias.base.get()
                && end <= layout.alias.base.get() + layout.alias.size
            {
                if space
                    .map_physical(GuestAddr::new(start), end - start)
                    .map_err(|e| format!("capture alias map: {e:?}"))?
                    != SvcResult::OK
                {
                    return Err("captured alias mapping was rejected".into());
                }
            } else {
                return Err(format!(
                    "captured address {start:#x}..{end:#x} is outside restored heap/alias layout; relocation is not allowed"
                ));
            }
        }
        let heap_size =
            (heap_end - layout.heap.base.get()).div_ceil(memory::FREEZE_SIZE) * memory::FREEZE_SIZE;
        if heap_size != 0 {
            space
                .set_heap_size(heap_size)
                .map_err(|e| format!("capture heap commit: {e:?}"))?;
        }
        for (address, bytes) in &merged {
            space
                .write(GuestAddr::new(*address), bytes)
                .map_err(|e| format!("capture restore: {e:?}"))?;
        }
        Ok(Self {
            memory: GuestMemory::new(Arc::new(Mutex::new(space))),
            regions: merged,
            calls: Cell::new(0),
            readv_calls: Cell::new(0),
            bytes: Cell::new(0),
        })
    }
    fn reset_counts(&self) {
        self.calls.set(0);
        self.readv_calls.set(0);
        self.bytes.set(0);
    }
}

impl Memory for CapturedMemory {
    fn read_into(&self, address: u64, out: &mut [u8]) -> Result<(), Error> {
        self.calls.set(self.calls.get() + 1);
        self.bytes.set(self.bytes.get() + out.len() as u64);
        let end = address
            .checked_add(out.len() as u64)
            .ok_or(Error::Rejected("capture read wraps"))?;
        // Page padding is not captured input. Never let it become invented zero
        // coefficients or wave data if a replay asks for an uncaptured byte.
        if !self
            .regions
            .iter()
            .any(|(base, bytes)| address >= *base && end <= *base + bytes.len() as u64)
        {
            return Err(Error::Rejected("decoder requested uncaptured guest bytes"));
        }
        self.readv_calls.set(self.readv_calls.get() + 1);
        self.memory.read_into(address, out)
    }
}

fn replay(
    work: &Workload,
    memory: &CapturedMemory,
    scalar: bool,
    verify: bool,
) -> Result<u64, String> {
    let mut reads = if scalar {
        Reads::scalar()
    } else {
        Reads::default()
    };
    let mut digest = 0u64;
    for (index, case) in work.cases.iter().enumerate() {
        let mut cursor = case.before;
        let output = super::sample::<false>(
            &mut cursor,
            &case.wave,
            case.slot,
            memory,
            case.index,
            case.extra,
            &mut reads,
        )
        .map_err(|e| format!("actual case {index}: {e}"))?;
        if verify && (cursor != case.after || output.to_bits() != case.output.to_bits()) {
            return Err(format!(
                "actual case {index}: output/history mismatch mode={} expected={:?}/{:?} actual={:?}/{:?}",
                if scalar { "tiny-reads" } else { "tick-dma" },
                case.output,
                case.after,
                output,
                cursor
            ));
        }
        digest = digest.rotate_left(1)
            ^ u64::from(output.to_bits())
            ^ cursor.at
            ^ (cursor.h1 as u16 as u64) << 32
            ^ (cursor.h2 as u16 as u64) << 48;
    }
    Ok(std::hint::black_box(digest))
}

fn timed(
    work: &Workload,
    memory: &CapturedMemory,
    scalar: bool,
    repeats: usize,
) -> Result<(Duration, u64, u64, u64), String> {
    memory.reset_counts();
    let start = Instant::now();
    for _ in 0..repeats {
        std::hint::black_box(replay(work, memory, scalar, false)?);
    }
    Ok((
        start.elapsed(),
        memory.calls.get(),
        memory.readv_calls.get(),
        memory.bytes.get(),
    ))
}

pub fn benchmark(path: &Path, repeats: usize) -> Result<(), String> {
    if repeats == 0 {
        return Err("repeat count must be positive".into());
    }
    let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
    let work = decode(&bytes)?;
    let memory = CapturedMemory::open(&work)?;
    let before = replay(&work, &memory, true, true)?;
    let after = replay(&work, &memory, false, true)?;
    if before != after {
        return Err("before/after output-history digest mismatch".into());
    }
    println!(
        "adpcm workload={} voice={} source_rate={} output_rate={} frames={} actual_calls={} captured_bytes={} output_history_digest={before:016x} exact_outputs_history=PASS",
        path.display(),
        work.voice,
        work.source_rate,
        work.output_rate,
        work.frames,
        work.cases.len(),
        bytes.len()
    );
    // Both modes have already visited the same captured resident pages. Mapping,
    // file I/O and correctness validation are outside the timed decoder boundary.
    let before = timed(&work, &memory, true, repeats)?;
    let after = timed(&work, &memory, false, repeats)?;
    for (name, result) in [("before-tiny-reads", before), ("after-tick-dma", after)] {
        println!(
            "adpcm mode={name} repeats={repeats} elapsed_ns={} ns_per_voice_tick={} guest_read_calls={} process_vm_readv_calls={} guest_read_bytes={}",
            result.0.as_nanos(),
            result.0.as_nanos() / repeats as u128,
            result.1,
            result.2,
            result.3
        );
    }
    println!(
        "adpcm speedup={:.3}x boundary=real-decoder+GuestMemory+AddressSpace+process_vm_readv excludes=guest-kernel-scheduling,whole-game,audio-device",
        before.0.as_secs_f64() / after.0.as_secs_f64()
    );
    Ok(())
}
