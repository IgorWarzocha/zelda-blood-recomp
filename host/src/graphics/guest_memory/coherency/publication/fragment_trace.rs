//! Bounded, read-only proof of which fragmented DMA rows could instead lend
//! a currently accepted host release. Observation never publishes or waits.
use super::{super::authority::State, *};
use memory::CpuGuardFault;
use platform::frame_trace as trace;
use std::sync::{
    LazyLock,
    atomic::{AtomicUsize, Ordering},
};

const ATTEMPTS: usize = 12;
const ROWS: usize = 1024;
const MIN_SPANS: usize = 32;
static SELECTED: AtomicUsize = AtomicUsize::new(0);
static ENABLED: LazyLock<bool> = LazyLock::new(|| {
    std::env::var_os("ZELDA_NVN_FRAGMENT_PUBLICATION_TRACE").as_deref() == Some("1".as_ref())
});

#[derive(Default)]
struct Count {
    rows: usize,
    bytes: u64,
}

impl Count {
    fn add(&mut self, bytes: u64) {
        self.rows += 1;
        self.bytes += bytes;
    }
}

struct Mapping {
    cpu_base: Option<u64>,
    physical: Option<Range<u64>>,
    memory_flags: u32,
    pool_flags: u32,
    live: bool,
    mapped: bool,
    bulk_direct: bool,
    first_cpu: u64,
    last_cpu: u64,
    first_release: Option<u64>,
    last_release: Option<u64>,
    partial_release_bytes: u64,
    exact: Count,
    broad: Count,
    no_release: Count,
    not_raw: Count,
    unmapped: Count,
    pending: Count,
}

impl Mapping {
    fn new(pool: &Pool, start: u64) -> Self {
        Self {
            cpu_base: pool.source,
            physical: pool.physical_range(),
            memory_flags: pool.memory_properties(),
            pool_flags: pool.flags,
            live: pool.is_live(),
            mapped: pool.has_mapped_raw(),
            bulk_direct: pool.direct_publication(false),
            first_cpu: start,
            last_cpu: start,
            first_release: None,
            last_release: None,
            partial_release_bytes: 0,
            exact: Count::default(),
            broad: Count::default(),
            no_release: Count::default(),
            not_raw: Count::default(),
            unmapped: Count::default(),
            pending: Count::default(),
        }
    }
}

pub(super) struct Receipt {
    ordinal: usize,
    fault: CpuGuardFault,
    newest: u64,
    cut: Result<u64, &'static str>,
    has_image: bool,
    spans: usize,
    bytes: usize,
    rows: usize,
    truncated: bool,
    snapshot_ns: u64,
    before_submit_ns: u64,
    mappings: BTreeMap<(u64, u64, u64, u64), Mapping>,
}

pub(super) fn capture(
    fault: Option<CpuGuardFault>,
    pages: &[PendingPage],
    state: &State,
    aliases: &residency::Aliases,
    device: &nvn::Device,
    spans: usize,
    bytes: usize,
) -> Option<Receipt> {
    if !*ENABLED || spans < MIN_SPANS || bytes > direct::FAULT_LOAN_BYTES {
        return None;
    }
    let fault = fault.filter(|fault| {
        !fault.write && pages[0].address == fault.address && pages[0].generation == fault.generation
    })?;
    let ordinal = match SELECTED.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
        (n <= ATTEMPTS).then_some(n + 1)
    }) {
        Ok(ATTEMPTS) => {
            trace::event(
                "nvn_fragmented_readback",
                format_args!("capture_cap={ATTEMPTS}"),
            );
            return None;
        }
        Ok(n) => n + 1,
        Err(_) => return None,
    };
    let start = trace::now_ns();
    let newest = &pages
        .iter()
        .max_by_key(|p| p.submission.0.value())?
        .submission
        .0;
    let cut = device
        .observed_host_raw_cut(newest)
        .map(nvn::Submission::value);
    let mut mappings = BTreeMap::new();
    let mut rows = 0;
    let mut truncated = false;
    let releases = aliases.host_visible.lock();
    'pages: for page in pages {
        let writer = &page.submission.0;
        let scope = page.address..page.address + PAGE_SIZE;
        let pending = state.pending_publication_overlap(scope.clone());
        for (cpu, owner) in state.raw.overlaps(scope) {
            if rows == ROWS {
                truncated = true;
                break 'pages;
            }
            rows += 1;
            let pool = &owner.0;
            let map = mappings
                .entry((page.address, page.generation, writer.value(), pool.serial))
                .or_insert_with(|| Mapping::new(pool, cpu.start));
            map.last_cpu = cpu.end;
            let size = cpu.end - cpu.start;
            if pending {
                map.pending.add(size);
                continue;
            }
            let Ok(span) = pool.cpu_slice(cpu.start, size) else {
                map.unmapped.add(size);
                continue;
            };
            if !pool.is_live() || !span.has_raw_host_mapping() {
                map.unmapped.add(size);
                continue;
            }
            if !aliases.observes_only_raw(std::slice::from_ref(&span)) {
                map.not_raw.add(size);
                continue;
            }
            let physical = span.address()..span.address() + size;
            let mut covered = 0;
            let mut first = u64::MAX;
            let mut last = 0;
            for (part, release) in releases.ranges.overlaps(physical) {
                let receipt = release.receipt();
                if receipt.same_timeline(writer) {
                    covered += part.end - part.start;
                    first = first.min(receipt.value());
                    last = last.max(receipt.value());
                }
            }
            if covered == size {
                map.exact.add(size);
                map.first_release = Some(map.first_release.map_or(first, |n| n.min(first)));
                map.last_release = Some(map.last_release.map_or(last, |n| n.max(last)));
            } else {
                map.partial_release_bytes += covered;
                if device
                    .lend_observed_host_raw(writer, std::slice::from_ref(&span))
                    .is_some()
                {
                    map.broad.add(size);
                } else {
                    map.no_release.add(size);
                }
            }
        }
    }
    drop(releases);
    let has_image = pages
        .iter()
        .any(|p| state.images.get(&p.address).is_some_and(|v| !v.is_empty()));
    let end = trace::now_ns();
    Some(Receipt {
        ordinal,
        fault,
        newest: newest.value(),
        cut,
        has_image,
        spans,
        bytes,
        rows,
        truncated,
        snapshot_ns: end.saturating_sub(start),
        before_submit_ns: end,
        mappings,
    })
}

impl Receipt {
    pub(super) fn accepted(self, readback: Option<&nvn::Readback>) {
        let accepted_ns = trace::now_ns();
        let batch = readback.map_or(0, |r| r.receipt().value());
        let site = crate::graphics::native_guard::blocked_fault_site(self.fault.tid);
        let site_ns = trace::now_ns().saturating_sub(accepted_ns);
        let ordinal = self.ordinal;
        trace::event(
            "nvn_fragmented_readback",
            format_args!(
                "ordinal={ordinal} batch={batch} page={} generation={} fault_tid={} fault_offset={} write={} site={site:?} newest_writer={} broad_cut={:?} coalesced_spans={} raw_bytes={} examined_rows={} truncated={} has_image={} exceeds_loan_spans={} probe_ns={} before_submit_ns={} accepted_ns={accepted_ns} site_ns={site_ns}",
                self.fault.address,
                self.fault.generation,
                self.fault.tid,
                self.fault.offset,
                self.fault.write,
                self.newest,
                self.cut,
                self.spans,
                self.bytes,
                self.rows,
                self.truncated,
                self.has_image,
                self.spans > direct::FAULT_LOAN_SPANS,
                self.snapshot_ns,
                self.before_submit_ns,
            ),
        );
        for ((page, generation, writer, pool), m) in self.mappings {
            trace::event(
                "nvn_fragmented_readback_mapping",
                format_args!(
                    "ordinal={ordinal} batch={batch} page={page} generation={generation} page_writer={writer} pool={pool} cpu_base={:?} physical={:?} memory_flags={:#x} pool_flags={:#x} live={} mapped={} bulk_direct={} cpu_clip_start={} cpu_clip_end={} exact_rows={} exact_bytes={} exact_release_min={:?} exact_release_max={:?} partial_release_bytes={} broad_rows={} broad_bytes={} no_release_rows={} no_release_bytes={} not_raw_rows={} not_raw_bytes={} unavailable_rows={} unavailable_bytes={} pending_rows={} pending_bytes={}",
                    m.cpu_base,
                    m.physical,
                    m.memory_flags,
                    m.pool_flags,
                    m.live,
                    m.mapped,
                    m.bulk_direct,
                    m.first_cpu,
                    m.last_cpu,
                    m.exact.rows,
                    m.exact.bytes,
                    m.first_release,
                    m.last_release,
                    m.partial_release_bytes,
                    m.broad.rows,
                    m.broad.bytes,
                    m.no_release.rows,
                    m.no_release.bytes,
                    m.not_raw.rows,
                    m.not_raw.bytes,
                    m.unmapped.rows,
                    m.unmapped.bytes,
                    m.pending.rows,
                    m.pending.bytes,
                ),
            );
        }
    }
}
