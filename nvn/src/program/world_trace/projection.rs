//! Join prior accepted native writers to two original projection consumption cuts.
use crate::{
    PhysicalSlice,
    allocation::Buffer,
    commands::{CopyOrigin, Op},
};
use std::{
    fmt::Write,
    sync::{Arc, Weak},
};

const MAX_WRITES: usize = 32_768;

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
    src: Option<u64>,
}

impl Projection {
    pub(super) fn note(&mut self, at: (u64, usize, usize), op: &Op) {
        let (kind, src) = match op {
            Op::Copy { origin, src, .. } => (
                CopyOrigin::NAMES[origin.stat_index()],
                Some(src.buffer.address + src.offset),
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
                src,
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
                let source = row.src.map(|src| src + (a - row.offset));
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

    pub(super) fn report(&self, out: &mut String) {
        for cut in &self.cuts {
            out.push_str(cut);
        }
    }
}
