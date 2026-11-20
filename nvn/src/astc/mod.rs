//! GPU fallback for guest ASTC LDR textures without native image support.
mod plan;
mod record;
mod workspace;

use crate::{
    Error, PhysicalSlice, Recorder, Surface, TextureRegion, TextureRegionUpload, allocation::Span,
    commands::Op,
};
use ash::vk;
use std::sync::{Arc, Mutex};
use workspace::{Source, Workspace};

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
    /// The producer fills this packed block span on the GPU immediately
    /// before record(). No host capture or second compressed allocation.
    pub(crate) fn packed(
        &self,
        image: &Surface,
        format: Format,
        region: TextureRegion,
        span: Span,
    ) -> Result<Decode, Error> {
        let plan = plan::Plan::new(image, format, region, 0, 0)?;
        if plan.bytes != span.len {
            return Err(Error::Invalid("ASTC packed producer extent"));
        }
        let workspace = self.workspace(image)?;
        let upload = plan.bind(&workspace, span)?;
        Ok(Decode {
            image: image.clone(),
            workspace,
            format,
            uploads: vec![upload],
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
    workspace: Arc<Workspace>,
    format: Format,
    uploads: Vec<Upload>,
}

struct Upload {
    source: Span,
    region: TextureRegion,
    binding: Source,
    chunks: Vec<plan::Chunk>,
}

impl Decode {
    pub fn image(&self) -> &Surface {
        &self.image
    }

    pub fn spans(&self, mut visit: impl FnMut(&Span)) {
        for upload in &self.uploads {
            visit(&upload.source);
        }
    }

    pub fn regions(&self) -> impl Iterator<Item = TextureRegion> + '_ {
        self.uploads.iter().map(|u| u.region)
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
        let workspace = self.astc.workspace(image)?;
        let mut planned = Vec::with_capacity(uploads.len());
        for u in uploads {
            let p = plan::Plan::new(image, format, u.region, 0, 0)?;
            if p.bytes != u.bytes.len() as u64 {
                return Err(Error::Invalid("ASTC compressed upload length"));
            }
            let span = self.uploads.capture(self.ctx, u.bytes)?;
            planned.push(p.bind(&workspace, span)?);
        }
        self.ops.push(Op::Astc(Arc::new(Decode {
            image: image.clone(),
            workspace,
            format,
            uploads: planned,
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
        let upload = plan.bind(&workspace, source.span)?;
        self.ops.push(Op::Astc(Arc::new(Decode {
            image: image.clone(),
            workspace,
            format,
            uploads: vec![upload],
        })));
        Ok(())
    }
}
