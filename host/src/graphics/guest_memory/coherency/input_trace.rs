//! Optional evidence from the original input/mapping/copy cuts. No byte
//! acquisition, role reconstruction, extra mapping lookup or completion check.
use super::*;
use nvn::{InputRead, InputRole};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

pub(super) mod large_watch;

const TOTAL: &str = "nvn_input_authority";
const DETAIL: &str = "nvn_input_authority_range";
const COVERAGE: &str = "nvn_input_authority_coverage";
const WATCH: &str = "nvn_input_watch";
const MAX_PROJECTIONS: usize = 16_384;
const MAX_DETAILS_PER_ROLE_SOURCE: u64 = 32;

pub(super) fn active() -> bool {
    nvn::input_authority_diagnostics()
        && (platform::frame_trace::event_enabled(TOTAL)
            || super::super::lineage::enabled()
            || super::super::texture::diagnostics::enabled())
}

pub(super) fn watch_enabled() -> bool {
    platform::frame_trace::event_enabled(WATCH)
}

pub(super) struct Provenance {
    source: u64,
    rows: Vec<InputRead>,
    max_end: Vec<u64>,
    truncated: bool,
}

impl Provenance {
    pub(super) fn new(program: &nvn::Program) -> Option<Self> {
        if !nvn::input_authority_diagnostics() {
            return None;
        }
        let (source, rows, truncated) = program.input_read_provenance();
        let mut rows = rows.to_vec();
        rows.sort_unstable_by_key(|row| row.start);
        let mut end = 0;
        let max_end = rows
            .iter()
            .map(|row| {
                end = end.max(row.end);
                end
            })
            .collect();
        Some(Self {
            source,
            rows,
            max_end,
            truncated,
        })
    }
}

#[derive(Clone, Copy, PartialEq)]
struct Reader {
    operation: usize,
    // Wrapping offset maps canonical CPU bytes back to the original GPU VA.
    caller_delta: u64,
}

#[derive(Default)]
pub(super) struct Plan {
    pub(super) lineage: lineage::Plan,
    readers: BTreeMap<(u64, InputRole), residency::Intervals<Reader>>,
    writes: BTreeMap<u64, residency::Intervals<()>>,
    source: u64,
    map_revision: u64,
    truncated: bool,
    projections: usize,
}

impl Plan {
    pub(super) fn write(&mut self, pool: u64, range: Range<u64>) {
        self.writes.entry(pool).or_default().set(range, ());
    }

    pub(super) fn project(
        &mut self,
        provenance: &Provenance,
        pool: u64,
        caller: Range<u64>,
        cpu: u64,
    ) {
        let caller_delta = caller.start.wrapping_sub(cpu);
        let first = provenance
            .max_end
            .partition_point(|&end| end <= caller.start);
        for row in provenance.rows[first..]
            .iter()
            .take_while(|row| row.start < caller.end)
        {
            let l = row.start.max(caller.start);
            let r = row.end.min(caller.end);
            if l >= r {
                continue;
            }
            if self.projections == MAX_PROJECTIONS {
                self.truncated = true;
                return;
            }
            self.projections += 1;
            let range = cpu + (l - caller.start)..cpu + (r - caller.start);
            let reader = Reader {
                operation: row.operation,
                caller_delta,
            };
            let coverage = self.readers.entry((pool, row.role)).or_default();
            // Preserve first use within each role even when two virtual
            // addresses project onto the same canonical bytes.
            let mut update = coverage.gaps(range.clone());
            update.extend(
                coverage.overlaps(range).filter_map(|(part, prior)| {
                    (reader.operation < prior.operation).then_some(part)
                }),
            );
            for part in update {
                coverage.set(part, reader);
            }
        }
    }

    pub(super) fn finish(&mut self, provenance: Provenance, revision: u64) {
        self.source = provenance.source;
        self.map_revision = revision;
        self.truncated |= provenance.truncated;
    }
}

#[derive(Clone, Copy)]
pub(super) enum Origin {
    Copied { mapping: Mapping, stamp: (u64, u64) },
    StampReuse { mapping: Mapping, stamp: (u64, u64) },
    CanonicalCopy,
    AcceptedRawGpu,
    PendingGpu,
}

type Mapping = (usize, u64, u64, bool);
const SOURCES: usize = 5;
const ROLES: usize = nvn::InputRole::DescriptorBuffer as usize + 1;

impl Origin {
    fn kind(self) -> usize {
        match self {
            Self::Copied { .. } => 0,
            Self::StampReuse { .. } => 1,
            Self::CanonicalCopy => 2,
            Self::AcceptedRawGpu => 3,
            Self::PendingGpu => 4,
        }
    }

    fn mapping(self) -> (Mapping, (u64, u64)) {
        match self {
            Self::Copied { mapping, stamp } | Self::StampReuse { mapping, stamp } => {
                (mapping, stamp)
            }
            _ => ((0, 0, 0, false), (0, 0)),
        }
    }
}

struct Detail {
    role: InputRole,
    origin: Origin,
    pool: u64,
    flags: u32,
    properties: u32,
    source: u64,
    map_revision: u64,
    native_map: Option<usize>,
    reader: Reader,
    range: Range<u64>,
}

/// Per-role bytes are unique inside one original program, not across roles
/// or consumer occurrences. The physical seed counters give actual copy work.
#[derive(Default)]
pub(super) struct Rows {
    pub(super) lineage: lineage::Rows,
    pub(super) large_watch: Option<Box<large_watch::Rows>>,
    counts: BTreeMap<(InputRole, u32), Counts>,
    details: BTreeMap<(InputRole, usize), Detail>,
    watch: BTreeMap<u64, memory::CpuWatchCounts>,
    truncated: bool,
}

impl Rows {
    pub(super) fn watch(&mut self, pool: u64, counts: memory::CpuWatchCounts) {
        self.watch.entry(pool).or_default().add(counts);
    }

    pub(super) fn record(&mut self, plan: &Plan, pool: &Pool, range: Range<u64>, origin: Origin) {
        self.lineage.origin(pool.serial, &range, origin);
        if let Some(watch) = &mut self.large_watch {
            watch.source_stamp(origin);
        }
        self.truncated |= plan.truncated;
        let properties = pool.memory_properties();
        let kind = origin.kind();
        for (&(_, role), readers) in plan
            .readers
            .range((pool.serial, InputRole::Other)..=(pool.serial, InputRole::DescriptorBuffer))
        {
            for (part, &reader) in readers.overlaps(range.clone()) {
                let counts = self.counts.entry((role, properties)).or_default();
                counts.bytes[kind] += part.end - part.start;
                if let Some(writes) = plan.writes.get(&pool.serial) {
                    counts.write_overlap += writes
                        .overlaps(part.clone())
                        .map(|(part, _)| part.end - part.start)
                        .sum::<u64>();
                }
                self.details.entry((role, kind)).or_insert_with(|| {
                    let mut origin = origin;
                    match &mut origin {
                        Origin::Copied { mapping, .. } | Origin::StampReuse { mapping, .. } => {
                            mapping.1 += part.start - range.start;
                        }
                        _ => {}
                    }
                    Detail {
                        role,
                        origin,
                        pool: pool.serial,
                        flags: pool.flags,
                        properties,
                        source: plan.source,
                        map_revision: plan.map_revision,
                        native_map: None,
                        reader,
                        range: part,
                    }
                });
            }
        }
    }

    pub(super) fn identify(&mut self, program: &nvn::Program) {
        if let Some(watch) = &mut self.large_watch {
            watch.identify(program);
        }
        for detail in self.details.values_mut() {
            let caller = detail.range.start.wrapping_add(detail.reader.caller_delta);
            detail.native_map = program.input_mapping_identity(caller);
        }
    }
}

#[derive(Default)]
struct Counts {
    bytes: [u64; SOURCES],
    write_overlap: u64,
    mixed_programs: u64,
}

#[derive(Default)]
pub(super) struct Accepted {
    lineage: lineage::Accepted,
    large_watch: Option<Box<large_watch::Accepted>>,
    counts: BTreeMap<(InputRole, u32, bool), Counts>,
    details: BTreeMap<(InputRole, usize, bool), Detail>,
    watch: BTreeMap<(u64, bool), memory::CpuWatchCounts>,
    operations: usize,
    truncated: bool,
}

impl Accepted {
    pub(super) fn admit(&mut self, rows: Rows, gpu_gated: bool) {
        self.lineage.admit(rows.lineage, gpu_gated);
        if let Some(watch) = rows.large_watch {
            self.large_watch
                .get_or_insert_with(Default::default)
                .admit(*watch, gpu_gated);
        }
        self.operations += 1;
        self.truncated |= rows.truncated;
        for ((role, properties), counts) in rows.counts {
            let totals = self
                .counts
                .entry((role, properties, gpu_gated))
                .or_default();
            let [copied, retained, canonical, raw, pending] = counts.bytes;
            totals.mixed_programs +=
                u64::from(copied + retained + canonical > 0 && raw + pending > 0);
            totals.write_overlap += counts.write_overlap;
            for (total, count) in totals.bytes.iter_mut().zip(counts.bytes) {
                *total += count;
            }
        }
        for ((role, kind), detail) in rows.details {
            self.details
                .entry((role, kind, gpu_gated))
                .or_insert(detail);
        }
        for (pool, counts) in rows.watch {
            self.watch.entry((pool, gpu_gated)).or_default().add(counts);
        }
    }

    pub(super) fn emit(self, receipt: u64, device: &nvn::Device) {
        self.lineage.emit(receipt, device);
        if let Some(watch) = self.large_watch {
            watch.emit(receipt);
        }
        if self.operations == 0 {
            return;
        }
        platform::frame_trace::event(
            COVERAGE,
            format_args!(
                "batch={receipt} accepted_programs={} provenance_truncated={}",
                self.operations,
                u8::from(self.truncated),
            ),
        );
        for ((pool, gpu_gated), counts) in self.watch {
            let memory::CpuWatchCounts {
                async_spans,
                async_pages,
                async_dirty_pages,
                async_ns,
                sync_spans,
                sync_pages,
                sync_dirty_pages,
            } = counts;
            platform::frame_trace::event(
                WATCH,
                format_args!(
                    "batch={receipt} pool={pool} gpu_gated={} async_spans={async_spans} async_pages={async_pages} async_dirty_pages={async_dirty_pages} async_ns={async_ns} sync_spans={sync_spans} sync_pages={sync_pages} sync_dirty_pages={sync_dirty_pages}",
                    u8::from(gpu_gated),
                ),
            );
        }
        for ((role, properties, gpu_gated), counts) in self.counts {
            let [copied, unchanged, canonical, raw, pending] = counts.bytes;
            if role == InputRole::GraphicsStorage && copied + unchanged + canonical > 0 {
                observe_dma_buf(device, receipt, gpu_gated);
            }
            platform::frame_trace::event(
                TOTAL,
                format_args!(
                    "batch={receipt} role={role:?} memory_flags={properties:#x} gpu_gated={} copied={copied} unchanged={unchanged} canonical_copy={canonical} accepted_raw_gpu={raw} pending_gpu={pending} mixed_programs={} same_program_write_overlap={}",
                    u8::from(gpu_gated),
                    counts.mixed_programs,
                    counts.write_overlap,
                ),
            );
        }
        static DETAILS: [AtomicU64; ROLES * SOURCES * 2] =
            [const { AtomicU64::new(0) }; ROLES * SOURCES * 2];
        for ((role, kind, gpu_gated), row) in self.details {
            let budget = &DETAILS[(role as usize * SOURCES + kind) * 2 + usize::from(gpu_gated)];
            if budget.fetch_add(1, Ordering::Relaxed) >= MAX_DETAILS_PER_ROLE_SOURCE {
                continue;
            }
            let ((mapping, offset, topology, shared), (native, canonical)) = row.origin.mapping();
            let caller = row.range.start.wrapping_add(row.reader.caller_delta);
            let native_map = row.native_map.unwrap_or(0);
            let source_kind = [
                "cpu_stamp_copy",
                "cpu_stamp_reuse",
                "canonical_copy",
                "accepted_raw_gpu",
                "pending_gpu",
            ][kind];
            platform::frame_trace::event(
                DETAIL,
                format_args!(
                    "batch={receipt} source={} first_role_op={} role={:?} gpu_gated={} origin={source_kind} pool={} pool_flags={:#x} memory_flags={:#x} map_revision={} caller={caller:#x} cpu={:#x} bytes={} gpu_map={native_map:#x} cpu_map={mapping:#x} backing_offset={offset:#x} topology={topology} shared={} native_epoch={native} canonical_epoch={canonical}",
                    row.source,
                    row.reader.operation,
                    row.role,
                    u8::from(gpu_gated),
                    row.pool,
                    row.flags,
                    row.properties,
                    row.map_revision,
                    row.range.start,
                    row.range.end - row.range.start,
                    u8::from(shared),
                ),
            );
        }
    }
}

fn observe_dma_buf(device: &nvn::Device, receipt: u64, gpu_gated: bool) {
    let Some(cap) = device.graphics_storage_dma_buf() else {
        return;
    };
    const EVENT: &str = "nvn_dma_buf_storage_candidate";
    static OBSERVED: [AtomicBool; 2] = [const { AtomicBool::new(false) }; 2];
    if platform::frame_trace::event_enabled(EVENT)
        && !OBSERVED[usize::from(gpu_gated)].swap(true, Ordering::Relaxed)
    {
        platform::frame_trace::event(
            EVENT,
            format_args!(
                "batch={receipt} role=GraphicsStorage gpu_gated={} importable={} dedicated_only={} handle_type={:#x} fd_memory_types=unchecked backing=not_admitted",
                u8::from(gpu_gated),
                cap.importable(),
                cap.dedicated_only(),
                cap.handle_type.as_raw(),
            ),
        );
    }
}
