//! Diagnose original projection and full camera producer cuts.
use crate::{
    PhysicalSlice,
    allocation::{Buffer, Span},
    commands::{CopyOrigin, Op},
    upload_arena::UploadWitness,
};
use std::{
    fmt::Write,
    sync::{Arc, Weak},
};

const MAX_WRITES: usize = 32_768;
const CAMERA_BYTES: usize = native_vk::scene::CAMERA_BYTES as usize;

#[derive(Default)]
pub(super) struct Projection {
    writes: Vec<WriteAt>,
    omitted: usize,
    cuts: Vec<String>,
}

struct WriteAt {
    owner: Weak<Buffer>,
    offset: u64,
    size: u64,
    at: (u64, usize, usize),
    kind: &'static str,
    gated: bool,
    src: Option<CopySource>,
}

#[derive(Clone)]
struct CopySource {
    address: u64,
    cpu_alias: Option<(u64, u64)>,
    upload: Option<UploadWitness>,
}

impl CopySource {
    fn capture(span: &Span) -> Self {
        let address = span.buffer.address + span.offset;
        Self {
            address,
            cpu_alias: span
                .buffer
                .guest_origin
                .get()
                .filter(|pool| pool.contains(address, span.len))
                .and_then(|pool| pool.cpu_alias(address, span.len)),
            upload: UploadWitness::transfer(span),
        }
    }
}

impl Projection {
    pub(super) fn note(&mut self, at: (u64, usize, usize), op: &Op, gated: bool) {
        let (kind, src) = match op {
            Op::Copy { origin, src, .. } => (
                CopyOrigin::NAMES[origin.stat_index()],
                Some(CopySource::capture(src)),
            ),
            Op::Launch(launch) => (launch.kind(), None),
            Op::EventSignal(_) => ("event_signal", None),
            Op::Fill { .. } => ("fill", None),
            Op::TileTransfer(_) => ("tile_transfer", None),
            _ => ("other_native_write", None),
        };
        super::super::buffers::visit(op, |span, scope| {
            if !scope.write {
                return;
            }
            if self.writes.len() == MAX_WRITES {
                self.omitted += 1;
                return;
            }
            self.writes.push(WriteAt {
                owner: Arc::downgrade(&span.buffer),
                offset: span.offset,
                size: span.len,
                at,
                kind,
                gated,
                src: src.clone(),
            });
        });
    }

    pub(super) fn cut(&mut self, label: &'static str, bank: &PhysicalSlice, cpu: Option<u64>) {
        // Selected VS/origin each use C3 P at 0x70..0xb0. Track only the
        // relevant byte intersections, not neighbouring camera payloads.
        let Ok(projection) = bank.slice(0x70, 64) else {
            return;
        };
        let lo = projection.span.offset;
        let hi = lo + projection.size();
        let owner = Arc::downgrade(&projection.span.buffer);
        let address = |base: Option<u64>| {
            base.map(|a| format!("{a:#x}"))
                .unwrap_or_else(|| "none".into())
        };
        let mut out = format!(
            "projection_cut={label} gpu_bank={} cpu_bank={} watch_p02={} watch_p12={} physical={:#x} before_native_writes={} clipped={}\n",
            address(bank.diagnostic_guest_address()),
            address(cpu),
            address(cpu.and_then(|a| a.checked_add(0x78))),
            address(cpu.and_then(|a| a.checked_add(0x88))),
            projection.address(),
            self.writes.len(),
            self.omitted,
        );
        let mut hits = 0;
        for row in self.writes.iter().rev() {
            let a = lo.max(row.offset);
            let b = hi.min(row.offset + row.size);
            if a >= b || !row.owner.ptr_eq(&owner) {
                continue;
            }
            hits += 1;
            if hits <= 16 {
                let source = row.src.as_ref().map(|src| src.address + (a - row.offset));
                writeln!(
                    out,
                    "  {:?} {} projection_bytes=[{}, {}) src_intersection_physical={}",
                    row.at,
                    row.kind,
                    a - lo,
                    b - lo,
                    address(source),
                )
                .unwrap();
            }
        }
        writeln!(
            out,
            "  intersecting_native_writers={hits}; no hit excludes only recorded native writes. CPU watch must catch same-value stores."
        )
        .unwrap();
        self.cuts.push(out);
    }

    pub(super) fn camera(
        &mut self,
        at: (u64, usize, usize),
        bank: &PhysicalSlice,
        slot: usize,
        previous: Option<usize>,
        reset: bool,
        commands: (Option<usize>, usize),
    ) {
        if bank.size() != CAMERA_BYTES as u64 {
            return;
        }
        let lo = bank.span.offset;
        let hi = lo + bank.size();
        let owner = Arc::downgrade(&bank.span.buffer);
        let mut out = format!(
            "camera_cut={at:?} physical={:#x} slot={slot} previous_slot={previous:?} force_reset={reset} program_commands={:?} later_programs={} camera_point=none accepted_tail={} clipped={}\n",
            bank.address(),
            commands.0,
            commands.1,
            at.0,
            self.omitted,
        );
        let mut hits = 0;
        let mut values = [0; CAMERA_BYTES];
        let mut seen = [false; CAMERA_BYTES];
        let mut upload_bytes = 0;
        for row in self.writes.iter().rev() {
            let a = lo.max(row.offset);
            let b = hi.min(row.offset + row.size);
            if a >= b || !row.owner.ptr_eq(&owner) {
                continue;
            }
            hits += 1;
            let from = (a - lo) as usize;
            let to = (b - lo) as usize;
            let offset = a - row.offset;
            let mut bytes = [0; CAMERA_BYTES];
            let mut miss = None;
            let src = row.src.as_ref();
            let upload = !row.gated
                && src.and_then(|s| s.upload.as_ref()).is_some_and(|w| {
                    w.read(offset, &mut bytes[..to - from])
                        .inspect_err(|err| miss = Some(format!("{err:?}")))
                        .is_ok()
                });
            let mut newest = 0;
            for i in from..to {
                if !std::mem::replace(&mut seen[i], true) {
                    newest += 1;
                    if upload {
                        values[i] = bytes[i - from];
                    }
                }
            }
            if upload {
                upload_bytes += newest;
            }
            if hits <= 16 {
                let physical = src.map(|s| s.address + offset);
                let cpu_alias = src.and_then(|s| s.cpu_alias.map(|(p, a)| (p, a + offset)));
                let upload_generation =
                    src.and_then(|s| s.upload.as_ref().map(UploadWitness::generation));
                writeln!(
                    out,
                    "  {:?} {} camera_bytes=[{from}, {to}) newest={newest} gated={} src_physical={physical:?} src_cpu_alias={cpu_alias:?} immutable_upload={upload} upload_generation={upload_generation:?} upload_miss={miss:?}",
                    row.at, row.kind, row.gated,
                )
                .unwrap();
            }
        }
        writeln!(
            out,
            "  intersecting_native_writers={hits} recorded_latest_upload_bytes={upload_bytes}/{CAMERA_BYTES}; CPU stores, external aliases and writes before arming are not excluded"
        )
        .unwrap();
        if self.omitted == 0 && upload_bytes == CAMERA_BYTES {
            out.push_str("  native_upload_candidate_hex=");
            for byte in values {
                write!(out, "{byte:02x}").unwrap();
            }
            out.push('\n');
        }
        self.cuts.push(out);
    }

    pub(super) fn report(&self, out: &mut String) {
        for cut in &self.cuts {
            out.push_str(cut);
        }
    }
}
