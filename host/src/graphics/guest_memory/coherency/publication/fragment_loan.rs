//! Reversible loan extension for the measured sparse uncached raw class.
use super::*;
use memory::CpuGuardFault;
use platform::frame_trace as trace;
use std::sync::LazyLock;

const MAX_SPANS: usize = 512;
const MAX_BYTES: usize = 8 * 1024;
static ENABLED: LazyLock<bool> = LazyLock::new(|| {
    std::env::var_os("ZELDA_NVN_FRAGMENT_DIRECT_LOAN").as_deref() == Some("1".as_ref())
});

pub(super) fn enabled(fault: Option<CpuGuardFault>, spans: &[CpuSpan], bytes: usize) -> bool {
    spans.len() > direct::FAULT_LOAN_SPANS
        && spans.len() <= MAX_SPANS
        && bytes <= MAX_BYTES
        && fault.is_some_and(|fault| !fault.write)
        && *ENABLED
        && spans.first().is_some_and(|first| {
            first.pool.is_live()
                && first.pool.has_mapped_raw()
                && !first.pool.direct_publication(false)
                && spans
                    .iter()
                    .all(|span| span.pool.serial == first.pool.serial && span.size() == 16)
        })
}

pub(super) struct Receipt {
    fault: CpuGuardFault,
    pool: u64,
    memory_flags: u32,
    spans: usize,
    bytes: usize,
    release: u64,
    admission_ns: u64,
    admitted_ns: u64,
    pub(super) bar_ns: u64,
    pub(super) write_ns: u64,
    pub(super) pages: usize,
}

pub(super) struct Started {
    ns: u64,
    pool: u64,
    memory_flags: u32,
}

impl Started {
    pub(super) fn trace(wanted: bool, spans: &[CpuSpan]) -> Option<Self> {
        if !wanted || !trace::event_enabled("nvn_fragmented_direct_loan") {
            return None;
        }
        let pool = &spans.first()?.pool;
        Some(Self {
            ns: trace::now_ns(),
            pool: pool.serial,
            memory_flags: pool.memory_properties(),
        })
    }
}

impl Receipt {
    pub(super) fn admitted(
        start: Started,
        fault: CpuGuardFault,
        spans: usize,
        bytes: usize,
        release: u64,
    ) -> Box<Self> {
        let now = trace::now_ns();
        Box::new(Self {
            fault,
            pool: start.pool,
            memory_flags: start.memory_flags,
            spans,
            bytes,
            release,
            admission_ns: now.saturating_sub(start.ns),
            admitted_ns: now,
            bar_ns: 0,
            write_ns: 0,
            pages: 0,
        })
    }

    pub(super) fn committed(self, begin: u64, begin_cpu: Option<u64>, committed: bool) {
        let end = trace::now_ns();
        let commit_cpu_ns = begin_cpu
            .zip(trace::thread_cpu_ns())
            .map(|(begin, end)| end.saturating_sub(begin));
        let fault = self.fault;
        trace::event(
            "nvn_fragmented_direct_loan",
            format_args!(
                "page={} generation={} fault_tid={} fault_offset={} pool={} memory_flags={:#x} release={} sources={} raw_bytes={} admission_ns={} admitted_ns={} commit_ns={} commit_cpu_ns={commit_cpu_ns:?} bar_ns={} direct_write_ns={} committed_pages={} committed={committed}",
                fault.address,
                fault.generation,
                fault.tid,
                fault.offset,
                self.pool,
                self.memory_flags,
                self.release,
                self.spans,
                self.bytes,
                self.admission_ns,
                self.admitted_ns,
                end.saturating_sub(begin),
                self.bar_ns,
                self.write_ns,
                self.pages,
            ),
        );
    }
}
