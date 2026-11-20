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
    pub(super) runs: Vec<(Arc<Pool>, u64, Payload)>,
    pub(super) stamps: Vec<(SourceRange, Option<CpuSourceStamp>)>,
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

    pub(super) fn copied(&self) -> u64 {
        self.runs.iter().map(|(_, _, p)| p.len()).sum()
    }

    pub(super) fn capture(
        &mut self,
        space: &memory::AddressSpace,
        pool: &Arc<Pool>,
        range: Range<u64>,
    ) -> Result<(), BootFault> {
        let size = length(range.end - range.start)?;
        let at = GuestAddr::new(range.start);
        if size >= 64 * 1024 {
            let src = self.device.capture_upload(size, fault, |out| {
                space.canonical_capture(at, out).map_err(mem)
            })?;
            self.direct_bytes += src.size();
            self.runs
                .push((pool.clone(), range.start, Payload::Upload(src)));
            return Ok(());
        }
        if let Some((owner, start, Payload::Small(bytes))) = self.runs.last_mut()
            && owner.serial == pool.serial
            && *start + bytes.len() as u64 == range.start
        {
            return space.canonical_read_append(at, size, bytes).map_err(mem);
        }
        let mut bytes = Vec::new();
        space
            .canonical_read_append(at, size, &mut bytes)
            .map_err(mem)?;
        self.runs
            .push((pool.clone(), range.start, Payload::Small(bytes)));
        Ok(())
    }
}
