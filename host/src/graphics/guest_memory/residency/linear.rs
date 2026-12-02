//! Pitch-linear R8 images are sampled from optimal host images. The CPU can
//! paint the same mapped storage again without creating another texture.
use super::*;
use memory::{CpuSourceBytes, CpuSourceChanges, CpuSourceStamp, GuestAddr};

pub(in crate::graphics::guest_memory) struct LinearInput {
    pub range: Range<u64>,
    pitch: u64,
    width: u32,
    height: u32,
    accepted: Mutex<Option<Arc<CpuSourceStamp>>>,
}

pub(in crate::graphics::guest_memory) struct Refresh {
    pub region: nvn::TextureRegion,
    pub pixels: nvn::PhysicalSlice,
    pub pitch: u64,
}

impl LinearInput {
    pub(in crate::graphics::guest_memory) fn from_cpu_seed(
        pool: &Pool,
        d: TexDesc,
        layout: Layout,
        storage: u64,
        stamp: Option<&CpuSourceStamp>,
    ) -> Option<Arc<Self>> {
        if !d.is_linear()
            || d.format != 1
            || d.target != 1
            || d.level_count() != 1
            || d.samples > 1
            || pool.is_virtual()
        {
            return None;
        }
        let base = pool
            .cpu()?
            .checked_add(storage.checked_sub(pool.address)?)?;
        let pitch = u64::from(guest_layout::linear_stride(&d).ok()?);
        if pitch < u64::from(d.width) || d.height == 0 || layout.size != pitch * u64::from(d.height)
        {
            return None;
        }
        Some(Arc::new(Self {
            range: base..base.checked_add(layout.size)?,
            pitch,
            width: d.width,
            height: d.height,
            accepted: Mutex::new(stamp.map(|s| Arc::new(s.clone()))),
        }))
    }

    pub(in crate::graphics::guest_memory) fn publish(
        &self,
        stamp: Arc<CpuSourceStamp>,
    ) -> Result<(), BootFault> {
        *self.accepted.lock().map_err(fault)? = Some(stamp);
        Ok(())
    }

    pub(in crate::graphics::guest_memory) fn capture(
        &self,
        device: &nvn::Device,
        source: CpuSourceBytes<'_>,
        pending: Option<&Arc<CpuSourceStamp>>,
        mut capture: impl FnMut(Refresh),
    ) -> Result<Option<Arc<CpuSourceStamp>>, BootFault> {
        let changes = if let Some(stamp) = pending {
            source.changes(self.range.clone(), Some(stamp))
        } else {
            source.changes(
                self.range.clone(),
                self.accepted.lock().map_err(fault)?.as_deref(),
            )
        };
        let mut rows = smallvec::SmallVec::<[Range<u32>; 2]>::new();
        let stamp = match changes {
            CpuSourceChanges::Unchanged => return Ok(None),
            CpuSourceChanges::Whole(stamp) => {
                rows.push(0..self.height);
                stamp
            }
            CpuSourceChanges::Partial { stamp, ranges } => {
                for r in ranges {
                    let lo = r.start - self.range.start;
                    let first = (lo / self.pitch
                        + u64::from(lo % self.pitch >= u64::from(self.width)))
                        as u32;
                    let end = (r.end - self.range.start).div_ceil(self.pitch) as u32;
                    if first >= end {
                        continue;
                    }
                    if let Some(last) = rows.last_mut()
                        && first <= last.end
                    {
                        last.end = last.end.max(end);
                    } else {
                        rows.push(first..end);
                    }
                }
                stamp
            }
        };
        for r in rows {
            let height = r.end - r.start;
            let address = GuestAddr::new(self.range.start + u64::from(r.start) * self.pitch);
            let bytes = u64::from(height - 1) * self.pitch + u64::from(self.width);
            let pixels = device.capture_upload(length(bytes)?, fault, |out| {
                source
                    .capture(address, out)
                    .map_err(|detail| BootFault::Memory { detail })
            })?;
            capture(Refresh {
                pixels,
                pitch: self.pitch,
                region: nvn::TextureRegion {
                    level: 0,
                    layer: 0,
                    offset: [0, r.start, 0],
                    extent: [self.width, height, 1],
                    aspects: nvn::abi::ImageAspectFlags::COLOR,
                },
            });
        }
        Ok(Some(Arc::new(stamp)))
    }
}
