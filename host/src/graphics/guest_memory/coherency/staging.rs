//! Fresh bulk ranges go straight to private transfer storage. Small dirty
//! pages coalesce before recording so one changed run is still one GPU copy.
use super::*;
use std::mem::MaybeUninit;

#[derive(Clone, Copy)]
pub(super) enum CaptureSource<'a> {
    Admitted(memory::CpuSourceBytes<'a>),
    Canonical(&'a memory::AddressSpace),
}

impl CaptureSource<'_> {
    fn capture<'out>(
        self,
        at: GuestAddr,
        out: &'out mut [MaybeUninit<u8>],
    ) -> Result<&'out [u8], BootFault> {
        match self {
            Self::Admitted(source) => source.capture(at, out),
            Self::Canonical(space) => space.canonical_capture(at, out),
        }
        .map_err(mem)
    }

    fn append(self, at: GuestAddr, size: usize, out: &mut Vec<u8>) -> Result<(), BootFault> {
        match self {
            Self::Admitted(source) => source.append(at, size, out),
            Self::Canonical(space) => space.canonical_read_append(at, size, out),
        }
        .map_err(mem)
    }
}

pub(super) enum Payload {
    Small(Vec<u8>),
    Upload(nvn::PhysicalSlice),
}

impl Payload {
    pub(super) fn len(&self) -> u64 {
        match self {
            Self::Small(bytes) => bytes.len() as u64,
            Self::Upload(source) => source.size(),
        }
    }
}

pub(super) struct Staging<'a> {
    device: &'a nvn::Device,
    pub(super) reused_bytes: u64,
    pub(super) direct_bytes: u64,
    pub(super) first_write_bytes: u64,
    pub(super) first_write_pages: u64,
    pub(super) runs: Vec<Run>,
    pub(super) stamps: sources::Updates,
    pub(super) trace_plan: Option<&'a input_trace::Plan>,
    pub(super) trace_rows: input_trace::Rows,
}

pub(super) struct Run {
    pub(super) pool: Arc<Pool>,
    pub(super) start: u64,
    pub(super) payload: Payload,
    pub(super) proofs: Vec<(Range<u64>, Arc<CpuSourceStamp>)>,
}

impl<'a> Staging<'a> {
    pub(super) fn new(device: &'a nvn::Device) -> Self {
        Self {
            device,
            reused_bytes: 0,
            direct_bytes: 0,
            first_write_bytes: 0,
            first_write_pages: 0,
            runs: Vec::new(),
            stamps: Vec::new(),
            trace_plan: None,
            trace_rows: input_trace::Rows::default(),
        }
    }

    pub(super) fn copied(&self) -> u64 {
        self.runs.iter().map(|run| run.payload.len()).sum()
    }

    pub(super) fn trace(
        &mut self,
        pool: &Pool,
        range: Range<u64>,
        origin: impl FnOnce() -> input_trace::Origin,
    ) {
        if let Some(plan) = self.trace_plan
            && !range.is_empty()
        {
            self.trace_rows.record(plan, pool, range, origin());
        }
    }

    pub(super) fn promote_seed(
        &mut self,
        space: &mut memory::AddressSpace,
        pool: &Arc<Pool>,
        range: Range<u64>,
    ) -> Result<Option<(memory::CpuSourceLease, u64)>, BootFault> {
        let size = length(range.end - range.start)?;
        let at = GuestAddr::new(range.start);
        if platform::memory::memory_headroom()
            .is_none_or(|sample| sample.available_bytes < (4 << 30) + size as u64)
        {
            platform::frame_trace::event(
                "nvn_source_watch",
                format_args!("pool={} bytes={size} result=host-headroom", pool.serial),
            );
            return Ok(None);
        }
        let mut lease = None;
        let mut proof = None;
        let mut diagnostic = None;
        let started = std::time::Instant::now();
        let _attempt = platform::frame_trace::Span::begin(
            "nvn_source_promotion",
            format_args!("pool={} bytes={size}", pool.serial),
        );
        // Reserve the real upload before migrating native WP. An
        // optional reservation decline cannot turn a seed hit into a fault.
        let upload = self.device.capture_upload(
            size,
            |error| Some(fault(error)),
            |out| {
                let Some((source, stamp)) = space.promote_cpu_source(range.clone()) else {
                    return Err(None);
                };
                lease = stamp.watch_lease();
                let bytes = source.capture(at, out).map_err(|error| Some(mem(error)))?;
                self.trace_rows.lineage.payload(
                    pool.serial,
                    range.start,
                    bytes,
                    crate::graphics::guest_memory::lineage::enabled()
                        .then(|| stamp.diagnostic_epochs()),
                );
                if self.trace_plan.is_some() {
                    diagnostic = Some((
                        source.diagnostic_mapping(range.start),
                        stamp.diagnostic_epochs(),
                    ));
                }
                proof = Some(Arc::new(stamp));
                Ok(bytes)
            },
        );
        let src = match upload {
            Ok(src) => src,
            Err(Some(error)) if lease.is_some() => {
                let _ = space.retire_cpu_source(&range, lease.as_ref().unwrap());
                return Err(error);
            }
            Err(error) => {
                let reason = if error.is_some() { "upload" } else { "memory" };
                platform::frame_trace::event(
                    "nvn_source_watch",
                    format_args!("pool={} bytes={size} result={reason}-declined", pool.serial),
                );
                return Ok(None);
            }
        };
        let stamp = proof.expect("native promotion completed the original seed capture");
        if let Some((mapping, stamp)) = diagnostic {
            self.trace(pool, range.clone(), || input_trace::Origin::Copied {
                mapping,
                stamp,
            });
        }
        let upload_allocation_bytes = src.allocation_witness().bytes();
        let capture_ns = started.elapsed().as_nanos().min(u64::MAX as u128) as u64;
        self.retain_upload(pool, range.clone(), src, Some(&stamp));
        self.stamps.push((pool.serial, range, Some(stamp)));
        eprintln!(
            "nvn: adaptive source pool={} captured_bytes={size} capture_ns={capture_ns} cpu={:#x} upload_allocation_bytes={upload_allocation_bytes}",
            pool.serial,
            at.get(),
        );
        platform::frame_trace::event(
            "nvn_source_watch",
            format_args!(
                "pool={} cpu={:#x} bytes={size} capture_ns={capture_ns} upload_allocation_bytes={upload_allocation_bytes} result=captured",
                pool.serial,
                at.get()
            ),
        );
        Ok(Some((
            lease.expect("captured source owns its original watch"),
            capture_ns,
        )))
    }

    pub(super) fn capture(
        &mut self,
        source: CaptureSource<'_>,
        pool: &Arc<Pool>,
        range: Range<u64>,
        proof: Option<&Arc<CpuSourceStamp>>,
    ) -> Result<(), BootFault> {
        let size = length(range.end - range.start)?;
        let stamp = crate::graphics::guest_memory::lineage::enabled()
            .then(|| proof.map(|proof| proof.diagnostic_epochs()))
            .flatten();
        let at = GuestAddr::new(range.start);
        if size >= 64 * 1024 {
            let src = self.device.capture_upload(size, fault, |out| {
                let bytes = source.capture(at, out)?;
                self.trace_rows
                    .lineage
                    .payload(pool.serial, range.start, bytes, stamp);
                Ok(bytes)
            })?;
            self.retain_upload(pool, range, src, proof);
            return Ok(());
        }
        if let Some(Run {
            pool: owner,
            start,
            payload: Payload::Small(bytes),
            proofs,
        }) = self.runs.last_mut()
            && owner.serial == pool.serial
            && *start + bytes.len() as u64 == range.start
        {
            source.append(at, size, bytes)?;
            self.trace_rows.lineage.payload(
                pool.serial,
                range.start,
                &bytes[bytes.len() - size..],
                stamp,
            );
            if let Some(stamp) = proof {
                if let Some((previous, original)) = proofs.last_mut()
                    && previous.end == range.start
                    && Arc::ptr_eq(original, stamp)
                {
                    previous.end = range.end;
                } else {
                    proofs.push((range, stamp.clone()));
                }
            }
            return Ok(());
        }
        let mut bytes = Vec::new();
        source.append(at, size, &mut bytes)?;
        self.trace_rows
            .lineage
            .payload(pool.serial, range.start, &bytes, stamp);
        self.runs.push(Run {
            pool: pool.clone(),
            start: range.start,
            payload: Payload::Small(bytes),
            proofs: proof
                .map(|stamp| (range, stamp.clone()))
                .into_iter()
                .collect(),
        });
        Ok(())
    }

    fn retain_upload(
        &mut self,
        pool: &Arc<Pool>,
        range: Range<u64>,
        src: nvn::PhysicalSlice,
        proof: Option<&Arc<CpuSourceStamp>>,
    ) {
        self.direct_bytes += src.size();
        self.runs.push(Run {
            pool: pool.clone(),
            start: range.start,
            payload: Payload::Upload(src),
            proofs: proof
                .map(|stamp| (range, stamp.clone()))
                .into_iter()
                .collect(),
        });
    }
}
