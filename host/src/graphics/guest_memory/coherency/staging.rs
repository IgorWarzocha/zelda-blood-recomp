//! Fresh bulk ranges go straight to private transfer storage. Small dirty
//! pages coalesce before recording so one changed run is still one GPU copy.
use super::*;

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
    pub(super) runs: Vec<Run>,
    pub(super) stamps: Vec<(SourceRange, Option<Arc<CpuSourceStamp>>)>,
}

/// An admitted source cut retains its original bytes and mutation witnesses.
/// It has no GPU or canonical CPU authority before the normal seed transaction.
pub(super) struct Captured {
    reused_bytes: u64,
    direct_bytes: u64,
    runs: Vec<Run>,
    stamps: Vec<(SourceRange, Option<Arc<CpuSourceStamp>>)>,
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
            runs: Vec::new(),
            stamps: Vec::new(),
        }
    }

    pub(super) fn finish(self) -> Captured {
        Captured {
            reused_bytes: self.reused_bytes,
            direct_bytes: self.direct_bytes,
            runs: self.runs,
            stamps: self.stamps,
        }
    }

    pub(super) fn absorb(&mut self, mut captured: Captured) {
        self.reused_bytes += captured.reused_bytes;
        self.direct_bytes += captured.direct_bytes;
        self.runs.append(&mut captured.runs);
        self.stamps.append(&mut captured.stamps);
    }

    pub(super) fn copied(&self) -> u64 {
        self.runs.iter().map(|run| run.payload.len()).sum()
    }

    pub(super) fn capture(
        &mut self,
        space: &memory::AddressSpace,
        pool: &Arc<Pool>,
        range: Range<u64>,
        proof: Option<&Arc<CpuSourceStamp>>,
    ) -> Result<(), BootFault> {
        let size = length(range.end - range.start)?;
        let at = GuestAddr::new(range.start);
        if size >= 64 * 1024 {
            let src = self.device.capture_upload(size, fault, |out| {
                space.canonical_capture(at, out).map_err(mem)
            })?;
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
            space.canonical_read_append(at, size, bytes).map_err(mem)?;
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
        space
            .canonical_read_append(at, size, &mut bytes)
            .map_err(mem)?;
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
}
