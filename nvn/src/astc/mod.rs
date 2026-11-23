//! GPU fallback for guest ASTC LDR textures without native image support.
mod encoded;
mod plan;
mod record;
mod transfer;
mod workspace;

use crate::{
    Error, PhysicalSlice, Recorder, Surface, TextureRegion, TextureRegionUpload, allocation::Span,
    commands::Op,
};
use ash::vk;
pub(crate) use encoded::{Blocks, Plane};
use std::sync::{Arc, Mutex};
pub(crate) use transfer::Read;
use workspace::Workspace;

#[derive(Clone, Copy)]
pub(crate) struct Format {
    block: [u32; 2],
    srgb: bool,
}

impl Format {
    pub fn of(format: vk::Format) -> Option<Self> {
        let i = format
            .as_raw()
            .checked_sub(vk::Format::ASTC_4X4_UNORM_BLOCK.as_raw())?;
        if !(0..28).contains(&i) {
            return None;
        }
        let block = crate::guest_layout::block_geometry(0x79 + (i / 2) as u32).ok()?;
        Some(Self {
            block: [block.width, block.height],
            srgb: i % 2 != 0,
        })
    }

    pub fn decoded(self) -> vk::Format {
        if self.srgb {
            vk::Format::R8G8B8A8_SRGB
        } else {
            vk::Format::R8G8B8A8_UNORM
        }
    }
}

#[derive(Default)]
pub(crate) struct Decoder(Mutex<Option<Arc<Workspace>>>);

impl Decoder {
    /// The alias converter updates the original blocks on-device before this decode.
    pub(crate) fn from_blocks(
        &self,
        image: &Surface,
        format: Format,
        region: TextureRegion,
        blocks: &Blocks,
    ) -> Result<Decode, Error> {
        let plan = plan::Plan::new(image, format, region, blocks.pitch, blocks.slice)?;
        if plan.bytes != blocks.span.len {
            return Err(Error::Invalid("ASTC encoded producer extent"));
        }
        let workspace = self.workspace(image)?;
        let upload = plan.bind(blocks.span.clone())?;
        Ok(Decode {
            image: image.clone(),
            payload: Payload {
                workspace,
                format,
                uploads: vec![upload],
                layers: Vec::new(),
            },
        })
    }

    /// Seed the original compressed plane for a virgin texture. Unlike a
    /// retained decode, the private payload need not own its destination.
    pub(crate) fn initial(
        &self,
        image: &Surface,
        arena: &crate::upload_arena::Uploads,
        uploads: &[TextureRegionUpload<'_>],
    ) -> Result<Payload, Error> {
        let slot = &image.0.encoded;
        let format = image.0.astc.ok_or(Error::Invalid("initial ASTC target"))?;
        if uploads.is_empty() {
            return Err(Error::Invalid("empty initial ASTC upload"));
        }
        if slot.get().is_some() {
            return self.capture(image, format, arena, uploads);
        }
        let info = image.0.info;
        let mut seen = std::collections::HashSet::with_capacity(uploads.len());
        let mut plans = Vec::with_capacity(uploads.len());
        for u in uploads {
            let p = plan::Plan::new(image, format, u.region, 0, 0)?;
            if p.bytes != u.bytes.len() as u64 {
                return Err(Error::Invalid("ASTC compressed upload length"));
            }
            let r = u.region;
            if r.offset != [0; 3]
                || r.extent != info.extent.map(|n| (n >> r.level).max(1))
                || !seen.insert((r.level, r.layer))
            {
                return self.capture(image, format, arena, uploads);
            }
            plans.push(p);
        }
        let mut plane = Plane::new(image, format)?;
        let seeded = plane.seed(uploads)?;
        if slot.set(plane).is_err() || !seeded {
            return self.capture(image, format, arena, uploads);
        }
        let plane = slot.get().unwrap();
        let workspace = self.workspace(image)?;
        let planned = plans
            .into_iter()
            .zip(uploads)
            .map(|(p, u)| p.bind(plane.blocks(format, u.region)?.span))
            .collect::<Result<Vec<_>, _>>()?;
        let layers = plan::LayerBatch::seeded(image, &planned);
        use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
        static SEEDED: AtomicU64 = AtomicU64::new(0);
        static BYTES: AtomicU64 = AtomicU64::new(0);
        let bytes: u64 = planned.iter().map(|u| u.source.len).sum();
        let bytes = BYTES.fetch_add(bytes, Relaxed) + bytes;
        let surfaces = SEEDED.fetch_add(1, Relaxed) + 1;
        if surfaces.is_power_of_two() {
            eprintln!(
                "nvn: ASTC initial uploads seeded in place surfaces={surfaces} copy_bytes_removed={bytes}"
            );
        }
        Ok(Payload {
            workspace,
            format,
            uploads: planned,
            layers,
        })
    }

    fn capture(
        &self,
        image: &Surface,
        format: Format,
        arena: &crate::upload_arena::Uploads,
        uploads: &[TextureRegionUpload<'_>],
    ) -> Result<Payload, Error> {
        let workspace = self.workspace(image)?;
        let mut planned = Vec::with_capacity(uploads.len());
        for u in uploads {
            let p = plan::Plan::new(image, format, u.region, 0, 0)?;
            if p.bytes != u.bytes.len() as u64 {
                return Err(Error::Invalid("ASTC compressed upload length"));
            }
            let span = arena.capture(&image.0.ctx, u.bytes)?;
            planned.push(p.capture(image, format, span)?);
        }
        Ok(Payload {
            workspace,
            format,
            uploads: planned,
            layers: Vec::new(),
        })
    }

    fn workspace(&self, image: &Surface) -> Result<Arc<Workspace>, Error> {
        let mut cached = self
            .0
            .lock()
            .map_err(|_| Error::Invalid("ASTC decoder poisoned"))?;
        if let Some(cached) = &*cached {
            return Ok(cached.clone());
        }
        let workspace = Arc::new(Workspace::new(&image.0.ctx)?);
        *cached = Some(workspace.clone());
        eprintln!("nvn: ASTC LDR GPU decoder selected; guest storage remains compressed");
        Ok(workspace)
    }
}

pub(crate) struct Decode {
    image: Surface,
    payload: Payload,
}

pub(crate) struct Payload {
    workspace: Arc<Workspace>,
    format: Format,
    uploads: Vec<Upload>,
    layers: Vec<plan::LayerBatch>,
}

struct Upload {
    capture: Option<encoded::Copy>,
    source: Span,
    region: TextureRegion,
    pitch: u32,
    chunks: Vec<plan::Chunk>,
}

impl Decode {
    pub fn image(&self) -> &Surface {
        &self.image
    }

    pub fn spans(&self, mut visit: impl FnMut(&Span)) {
        for upload in &self.payload.uploads {
            visit(&upload.source);
            if let Some(c) = &upload.capture {
                visit(&c.source);
            }
        }
    }

    pub fn regions(&self) -> impl Iterator<Item = TextureRegion> + '_ {
        self.payload.uploads.iter().map(|u| u.region)
    }
}

impl Recorder<'_> {
    fn astc_target(&self, image: &Surface) -> Result<Format, Error> {
        if !Arc::ptr_eq(self.ctx, &image.0.ctx) {
            return Err(Error::WrongDevice);
        }
        image
            .0
            .astc
            .ok_or(Error::Invalid("target is not a decoded ASTC image"))
    }

    pub(crate) fn decode_astc_regions(
        &mut self,
        image: &Surface,
        uploads: &[TextureRegionUpload<'_>],
    ) -> Result<(), Error> {
        let format = self.astc_target(image)?;
        if uploads.is_empty() {
            return Ok(());
        }
        let payload = self.astc.capture(image, format, self.uploads, uploads)?;
        self.ops.push(Op::Astc(Arc::new(Decode {
            image: image.clone(),
            payload,
        })));
        Ok(())
    }

    /// Decode GPU-resident ASTC blocks without making them CPU-visible.
    pub(crate) fn decode_astc_buffer(
        &mut self,
        image: &Surface,
        region: TextureRegion,
        source: &PhysicalSlice,
        row_bytes: u64,
        image_bytes: u64,
    ) -> Result<(), Error> {
        let format = self.astc_target(image)?;
        let plan = plan::Plan::new(image, format, region, row_bytes, image_bytes)?;
        let source = source.slice(0, plan.bytes)?;
        if plan.packed() {
            self.attach(&source, true, false, false)?;
        } else {
            for (offset, size) in plan.row_ranges() {
                self.attach(&source.slice(offset, size)?, true, false, false)?;
            }
        }
        let workspace = self.astc.workspace(image)?;
        let upload = plan.capture(image, format, source.span)?;
        self.ops.push(Op::Astc(Arc::new(Decode {
            image: image.clone(),
            payload: Payload {
                workspace,
                format,
                uploads: vec![upload],
                layers: Vec::new(),
            },
        })));
        Ok(())
    }
}
