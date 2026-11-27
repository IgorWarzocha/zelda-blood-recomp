//! Original large CPU holes and their first two actual async harvest spans.
//! A split, partial or truncated envelope remains visible without another
//! mapping query or one row per consumer.
use super::*;
use crate::graphics::guest_memory::lineage::hex;
use memory::CpuAsyncWatchSpan;

const EVENT: &str = "nvn_input_watch_range";
const COVERAGE: &str = "nvn_input_watch_range_coverage";
const MIN_BYTES: u64 = 1 << 20;
const MAX_OPERATION_ROWS: usize = 8;
const MAX_BATCH_ROWS: usize = 64;

pub(in crate::graphics::guest_memory::coherency) fn wanted(range: &Range<u64>) -> bool {
    range.end - range.start >= MIN_BYTES && platform::frame_trace::event_enabled(EVENT)
}

#[derive(Default)]
pub(in crate::graphics::guest_memory::coherency) struct Rows {
    current: Option<Probe>,
    samples: Vec<Sample>,
    omitted: usize,
}

struct Probe {
    range: Range<u64>,
    mapping: Option<Mapping>,
    old: Option<(u64, u64)>,
    mixed_stamps: bool,
}

#[derive(PartialEq, Eq)]
struct Role {
    kind: InputRole,
    operation: usize,
    cpu: Range<u64>,
    caller: u64,
    native_map: Option<usize>,
}

struct Sample {
    pool: u64,
    pool_cpu: u64,
    pool_bytes: u64,
    pool_flags: u32,
    raw: Option<u64>,
    range: Range<u64>,
    mapping: Mapping,
    scans: [Option<CpuAsyncWatchSpan>; 2],
    async_spans: u64,
    async_pages: u64,
    sync_pages: u64,
    topology_changed: bool,
    old: Option<(u64, u64)>,
    mixed_stamps: bool,
    role: Option<Role>,
    source: u64,
    shaders: Vec<[u8; 32]>,
    projection_truncated: bool,
    uses: usize,
    dirty: u64,
    copied: u64,
    scanned_copy_bytes: u64,
    sampled_changes: [Option<Range<u64>>; 2],
    changes: usize,
    write_overlap: u64,
}

impl Rows {
    pub(in crate::graphics::guest_memory::coherency) fn begin(&mut self, range: Range<u64>) {
        self.current = Some(Probe {
            range,
            mapping: None,
            old: None,
            mixed_stamps: false,
        });
    }

    pub(in crate::graphics::guest_memory::coherency) fn clear(&mut self) {
        self.current = None;
    }

    pub(in crate::graphics::guest_memory::coherency) fn mapping(
        &mut self,
        range: &Range<u64>,
        mapping: impl FnOnce() -> Mapping,
    ) {
        if let Some(probe) = &mut self.current
            && probe.range == *range
        {
            probe.mapping = Some(mapping());
        }
    }

    pub(super) fn source_stamp(&mut self, origin: Origin) {
        if let Some(probe) = &mut self.current
            && let Origin::StampReuse { stamp, .. } = origin
        {
            probe.mixed_stamps |= *probe.old.get_or_insert(stamp) != stamp;
        }
    }

    pub(in crate::graphics::guest_memory::coherency) fn finish(
        &mut self,
        plan: &Plan,
        pool: &Pool,
        counts: memory::CpuWatchCounts,
        scans: [Option<CpuAsyncWatchSpan>; 2],
        reused: u64,
        changes: &[(u64, Range<u64>, Option<Arc<CpuSourceStamp>>)],
    ) {
        let Some(Probe {
            range,
            mapping,
            old,
            mixed_stamps,
        }) = self.current.take()
        else {
            return;
        };
        if scans[0].is_none() {
            return;
        }
        if self.samples.len() == MAX_OPERATION_ROWS {
            self.omitted += 1;
            let (index, smallest) = self
                .samples
                .iter()
                .enumerate()
                .min_by_key(|(_, row)| row.range.end - row.range.start)
                .unwrap();
            if smallest.range.end - smallest.range.start >= range.end - range.start {
                return;
            }
            self.samples.swap_remove(index);
        }
        let role = plan
            .readers
            .range((pool.serial, InputRole::Other)..=(pool.serial, InputRole::DescriptorBuffer))
            .flat_map(|(&(_, kind), rows)| {
                rows.overlaps(range.clone()).map(move |(cpu, reader)| Role {
                    kind,
                    operation: reader.operation,
                    caller: cpu.start.wrapping_add(reader.caller_delta),
                    cpu,
                    native_map: None,
                })
            })
            .max_by_key(|role| role.cpu.end - role.cpu.start);
        let write_overlap = plan.writes.get(&pool.serial).map_or(0, |writes| {
            writes
                .overlaps(range.clone())
                .map(|(part, _)| part.end - part.start)
                .sum()
        });
        // Exact staged bytes may change with a clean native scan, for example
        // after canonical publication. Intersect the actual seed fragments
        // with the scan geometry, not the enclosing original input.
        let scanned_copy_bytes = changes
            .iter()
            .map(|(_, part, _)| {
                scans
                    .iter()
                    .flatten()
                    .map(|scan| {
                        part.end
                            .min(scan.end)
                            .saturating_sub(part.start.max(scan.start))
                    })
                    .sum::<u64>()
            })
            .sum();
        self.samples.push(Sample {
            pool: pool.serial,
            pool_cpu: pool.address,
            pool_bytes: pool.size,
            pool_flags: pool.flags,
            raw: pool.physical_range().map(|range| range.start),
            copied: range.end - range.start - reused,
            range,
            mapping: mapping.unwrap_or_default(),
            scans,
            async_spans: counts.async_spans,
            async_pages: counts.async_pages,
            sync_pages: counts.sync_pages,
            topology_changed: false,
            old,
            mixed_stamps,
            role,
            source: plan.source,
            shaders: Vec::new(),
            projection_truncated: plan.truncated,
            uses: 1,
            dirty: counts.async_dirty_pages,
            scanned_copy_bytes,
            sampled_changes: std::array::from_fn(|i| {
                changes.get(i).map(|(_, part, _)| part.clone())
            }),
            changes: changes.len(),
            write_overlap,
        });
    }

    pub(super) fn identify(&mut self, program: &nvn::Program) {
        for sample in &mut self.samples {
            if let Some(role) = &mut sample.role {
                role.native_map = program.input_mapping_identity(role.caller);
                sample
                    .shaders
                    .extend_from_slice(program.diagnostic_sources_at(role.operation));
            }
        }
    }
}

#[derive(Default)]
pub(super) struct Accepted {
    rows: Vec<(bool, Sample)>,
    omitted: usize,
}

impl Accepted {
    pub(super) fn admit(&mut self, rows: Rows, gated: bool) {
        self.omitted += rows.omitted;
        for row in rows.samples {
            let existing = self.rows.iter_mut().find(|(gate, item)| {
                *gate == gated
                    && row.pool == item.pool
                    && row.range == item.range
                    && row.mapping.0 == item.mapping.0
                    && row.scans == item.scans
                    && row.async_spans == item.async_spans
                    && row.async_pages == item.async_pages
                    && row.sync_pages == item.sync_pages
                    && row.role == item.role
                    && row.shaders == item.shaders
            });
            if let Some((_, item)) = existing {
                item.mixed_stamps |= item.old != row.old || row.mixed_stamps;
                item.topology_changed |= item.mapping.2 != row.mapping.2;
                item.projection_truncated |= row.projection_truncated;
                item.uses += row.uses;
                item.dirty += row.dirty;
                item.copied += row.copied;
                item.scanned_copy_bytes += row.scanned_copy_bytes;
                if item.sampled_changes[0].is_none() {
                    item.sampled_changes = row.sampled_changes;
                }
                item.changes += row.changes;
                item.write_overlap += row.write_overlap;
            } else if self.rows.len() < MAX_BATCH_ROWS {
                self.rows.push((gated, row));
            } else {
                let (index, (_, smallest)) = self
                    .rows
                    .iter()
                    .enumerate()
                    .min_by_key(|(_, (_, item))| item.range.end - item.range.start)
                    .unwrap();
                if smallest.range.end - smallest.range.start < row.range.end - row.range.start {
                    self.omitted += smallest.uses;
                    self.rows[index] = (gated, row);
                } else {
                    self.omitted += 1;
                }
            }
        }
    }

    pub(super) fn emit(self, batch: u64) {
        if self.omitted != 0 {
            platform::frame_trace::event(
                COVERAGE,
                format_args!("batch={batch} omitted={}", self.omitted),
            );
        }
        for (gated, row) in self.rows {
            let (mapping, offset, topology, shared) = row.mapping;
            let (native, canonical) = row.old.unwrap_or_default();
            let (role, operation, cpu, len, caller, native_map) =
                row.role.map_or((None, 0, 0, 0, 0, 0), |role| {
                    (
                        Some(role.kind),
                        role.operation,
                        role.cpu.start,
                        role.cpu.end - role.cpu.start,
                        role.caller,
                        role.native_map.unwrap_or(0),
                    )
                });
            let shaders = row.shaders.iter().map(hex).collect::<Vec<_>>().join(",");
            let [(change, change_bytes), (second, second_bytes)] = row
                .sampled_changes
                .map(|part| part.map_or((0, 0), |r| (r.start, r.end - r.start)));
            let begin = row.range.start;
            let end = row.range.end;
            let scans = row
                .scans
                .iter()
                .flatten()
                .map(|scan| {
                    format!(
                        "{:#x}@{:#x}..{:#x}+{:#x}:{}",
                        scan.mapping,
                        scan.start,
                        scan.end,
                        scan.start - scan.map_base,
                        u8::from(scan.shared),
                    )
                })
                .collect::<Vec<_>>()
                .join(",");
            let scan_geometry_complete =
                row.async_spans == row.scans.iter().flatten().count() as u64;
            platform::frame_trace::event(
                EVENT,
                format_args!(
                    "batch={batch} pool={} pool_cpu={:#x} pool_bytes={} pool_flags={:#x} pool_raw={:#x} gpu_gated={} cpu={begin:#x} bytes={} page_start={:#x} page_end={:#x} cpu_map={mapping:#x} offset={offset:#x} topology={topology} topology_changed={} shared={shared} uses={} async_dirty_pages={} copied_bytes={} changed_ranges={} first_change={change:#x} first_change_bytes={change_bytes} second_change={second:#x} second_change_bytes={second_bytes} copied_in_sampled_scans={} seed_native_epoch={native} seed_canonical_epoch={canonical} mixed_stamps={} same_program_write_overlap={} source={} role={role:?} role_op={operation} role_cpu={cpu:#x} role_bytes={len} caller={caller:#x} native_map={native_map:#x} shaders={shaders} projection_truncated={} async_spans_per_use={} async_pages_per_use={} sync_pages_per_use={} scan_geometry_complete={scan_geometry_complete} scans={scans}",
                    row.pool,
                    row.pool_cpu,
                    row.pool_bytes,
                    row.pool_flags,
                    row.raw.unwrap_or(0),
                    u8::from(gated),
                    end - begin,
                    begin / PAGE_SIZE * PAGE_SIZE,
                    end.div_ceil(PAGE_SIZE) * PAGE_SIZE,
                    row.topology_changed,
                    row.uses,
                    row.dirty,
                    row.copied,
                    row.changes,
                    row.scanned_copy_bytes,
                    row.mixed_stamps,
                    row.write_overlap,
                    row.source,
                    row.projection_truncated,
                    row.async_spans,
                    row.async_pages,
                    row.sync_pages,
                ),
            );
        }
    }
}
