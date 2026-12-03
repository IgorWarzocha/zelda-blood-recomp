//! GPU fallback for guest ASTC LDR textures without native image support.
pub(crate) mod direct;
mod encoded;
mod plan;
mod record;
mod transfer;
mod workspace {
    //! One descriptorless decoder and bounded pixel/BC7 strips per native device.
    use super::{
        Format,
        plan::{BC7_BYTES, PIXEL_BYTES},
    };
    use crate::{Error, allocation::Buffer, context::Context, kernel::Kernel};
    use ash::vk;
    use native_vk::graphics::{ASTC_BC7_ENCODE_SPIRV, ASTC_BLOCK_PLANE_SPIRV, ASTC_TABLES};
    use std::sync::Arc;

    pub(super) struct Workspace {
        pipeline: Kernel,
        bc7_pipeline: Option<Kernel>,
        pub pixels: Arc<Buffer>,
        pub bc7_blocks: Option<Arc<Buffer>>,
        tables: Arc<Buffer>,
    }

    impl Workspace {
        pub fn new(ctx: &Arc<Context>) -> Result<Self, Error> {
            let bc7 = ctx.caps.core.texture_compression_bc != 0;
            Ok(Self {
                pipeline: Kernel::new(ctx, ASTC_BLOCK_PLANE_SPIRV, 64, "nvn.astc_blocks")?,
                bc7_pipeline: bc7
                    .then(|| Kernel::new(ctx, ASTC_BC7_ENCODE_SPIRV, 32, "nvn.astc_bc7"))
                    .transpose()?,
                pixels: Buffer::new(ctx, PIXEL_BYTES, false)?,
                bc7_blocks: bc7
                    .then(|| Buffer::new(ctx, BC7_BYTES, false))
                    .transpose()?,
                tables: Buffer::upload(ctx, &ASTC_TABLES)?,
            })
        }
        pub fn dispatch(
            &self,
            cmd: vk::CommandBuffer,
            [width, height]: [u32; 2],
            src: u64,
            pitch: u32,
            f: Format,
            [layers, stride]: [u32; 2],
        ) {
            let [bw, bh] = f.block;
            let bx = width.div_ceil(bw);
            let by = height.div_ceil(bh);
            let words = [
                0,
                0,
                width,
                height,
                bw,
                bh,
                bx,
                stride,
                u32::from(f.srgb),
                pitch,
            ];
            let addresses = [src, self.pixels.address, self.tables.address];
            let push: [u8; 64] = std::array::from_fn(|i| {
                if i < 40 {
                    words[i / 4].to_le_bytes()[i % 4]
                } else {
                    addresses[(i - 40) / 8].to_le_bytes()[i % 8]
                }
            });
            let d = &self.pipeline.ctx.vk;
            unsafe {
                d.cmd_bind_pipeline(cmd, vk::PipelineBindPoint::COMPUTE, self.pipeline.handle);
                d.cmd_push_constants(
                    cmd,
                    self.pipeline.layout,
                    vk::ShaderStageFlags::COMPUTE,
                    0,
                    &push,
                );
                d.cmd_dispatch(cmd, bx.div_ceil((64 / (bw * bh)).max(1)), by, layers);
            }
        }
        pub fn dispatch_bc7(&self, cmd: vk::CommandBuffer, [width, height]: [u32; 2], layers: u32) {
            let pipeline = self
                .bc7_pipeline
                .as_ref()
                .expect("BC7 encoder pipeline required for BC7 ASTC target");
            let blocks = self
                .bc7_blocks
                .as_ref()
                .expect("BC7 scratch buffer required for BC7 ASTC target");
            let bx = width.div_ceil(4);
            let by = height.div_ceil(4);
            let words = [width, height, bx, by];
            let addresses = [self.pixels.address, blocks.address];
            let push: [u8; 32] = std::array::from_fn(|i| {
                if i < 16 {
                    words[i / 4].to_le_bytes()[i % 4]
                } else {
                    addresses[(i - 16) / 8].to_le_bytes()[i % 8]
                }
            });
            let d = &pipeline.ctx.vk;
            unsafe {
                d.cmd_bind_pipeline(cmd, vk::PipelineBindPoint::COMPUTE, pipeline.handle);
                d.cmd_push_constants(
                    cmd,
                    pipeline.layout,
                    vk::ShaderStageFlags::COMPUTE,
                    0,
                    &push,
                );
                d.cmd_dispatch(cmd, bx.div_ceil(8), by.div_ceil(8), layers);
            }
        }
    }
}
use crate::{
    Error, PhysicalSlice, Recorder, Surface, TextureRegion, TextureRegionUpload, allocation::Span,
    commands::Op, texture::packed::Packed,
};
use ash::vk;
pub(crate) use encoded::{Blocks, Plane};
use std::sync::{Arc, Mutex};
pub(crate) use transfer::Read;
use workspace::Workspace;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct Format {
    block: [u32; 2],
    srgb: bool,
    bc7: bool,
}

impl Format {
    /// Allocation and pre-realization view qualification must select the same
    /// physical format from the original enabled device features.
    pub fn emulated(format: vk::Format, native_ldr: bool) -> Option<Self> {
        Self::emulated_for(format, native_ldr, false)
    }

    pub fn emulated_for(format: vk::Format, native_ldr: bool, bc7: bool) -> Option<Self> {
        if native_ldr {
            None
        } else {
            Self::of(format).map(|f| f.with_bc7(bc7))
        }
    }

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
            bc7: false,
        })
    }

    pub fn with_bc7(self, bc7: bool) -> Self {
        Self { bc7, ..self }
    }

    pub fn is_bc7(self) -> bool {
        self.bc7
    }

    pub fn decoded(self) -> vk::Format {
        match (self.bc7, self.srgb) {
            (true, true) => vk::Format::BC7_SRGB_BLOCK,
            (true, false) => vk::Format::BC7_UNORM_BLOCK,
            (false, true) => vk::Format::R8G8B8A8_SRGB,
            (false, false) => vk::Format::R8G8B8A8_UNORM,
        }
    }
}

#[derive(Default)]
pub(crate) struct Decoder {
    strips: Mutex<Option<Arc<Workspace>>>,
    direct: Mutex<Option<Arc<direct::Pipeline>>>,
}

pub(crate) enum InitialSeed {
    Direct(direct::Seed),
    Copy { payload: Payload, mapped: bool },
}

impl InitialSeed {
    pub(crate) fn route(&self) -> &'static str {
        match self {
            Self::Direct(_) => "encoded-plane-direct",
            Self::Copy { mapped: true, .. } => "encoded-plane",
            Self::Copy { mapped: false, .. } => "encoded-transfer",
        }
    }

    pub(crate) fn write_scope(&self) -> (vk::PipelineStageFlags2, vk::AccessFlags2) {
        if matches!(self, Self::Direct(_)) {
            (
                vk::PipelineStageFlags2::COMPUTE_SHADER,
                vk::AccessFlags2::SHADER_STORAGE_WRITE,
            )
        } else {
            (
                vk::PipelineStageFlags2::COPY,
                vk::AccessFlags2::TRANSFER_WRITE,
            )
        }
    }

    pub(crate) fn record(&self, image: &Surface, cmd: vk::CommandBuffer) {
        match self {
            Self::Direct(body) => body.record(image, cmd),
            Self::Copy { payload, .. } => {
                payload.record(image, cmd);
                payload.release_seed_blocks(image, cmd);
            }
        }
    }
}

impl Decoder {
    /// Bind the decoder directly to the virgin plane that the tiling kernel
    /// fills. The same plane serves later encoded copies without rehydration.
    pub(crate) fn device_seed(
        &self,
        image: &Surface,
        parts: impl Iterator<Item = (TextureRegion, u64)>,
        archive: bool,
    ) -> Result<Payload, Error> {
        let format = image
            .0
            .astc
            .ok_or(Error::Invalid("device ASTC seed target"))?;
        let plane = Plane::device_seed(image, format, archive)?;
        let uploads = parts
            .map(|(region, bytes)| {
                let blocks = plane.blocks(format, region)?;
                let plan = plan::Plan::new(image, format, region, 0, 0)?;
                if plan.bytes != bytes {
                    return Err(Error::Invalid("device ASTC seed extent"));
                }
                plan.bind(blocks.span)
            })
            .collect::<Result<Vec<_>, _>>()?;
        let layers = plan::LayerBatch::seeded(image, &uploads);
        let workspace = self.workspace(image)?;
        image
            .0
            .encoded
            .set(plane)
            .map_err(|_| Error::Invalid("device initializer requires a virgin ASTC plane"))?;
        Ok(Payload {
            workspace,
            format,
            uploads,
            layers,
        })
    }

    /// The alias converter updates the original blocks on-device before this decode.
    pub(crate) fn from_blocks(
        &self,
        image: &Surface,
        format: Format,
        region: TextureRegion,
        blocks: &Blocks,
    ) -> Result<Decode, Error> {
        let decode_region = plan::bc7_aligned_region(image, format, region);
        let (region, aligned) = if decode_region == region {
            (region, None)
        } else {
            let plane = image
                .0
                .encoded
                .get()
                .ok_or(Error::Invalid("ASTC encoded plane missing"))?;
            (decode_region, Some(plane.blocks(format, decode_region)?))
        };
        let blocks = aligned.as_ref().unwrap_or(blocks);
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
    pub(crate) fn initial_packed(
        &self,
        image: &Surface,
        packed: &Packed<'_>,
    ) -> Result<InitialSeed, Error> {
        let format = image.0.astc.ok_or(Error::Invalid("initial ASTC target"))?;
        let mut plane = Plane::new(image, format)?;
        let seeded = plane.seed_packed(packed)?;
        image
            .0
            .encoded
            .set(plane)
            .map_err(|_| Error::Invalid("packed initializer requires a virgin ASTC plane"))?;
        let plane = image.0.encoded.get().unwrap();
        if image.0.storage_seed {
            if seeded {
                match self.direct_seed(image, format, plane) {
                    Ok(Some(body)) => return Ok(InitialSeed::Direct(body)),
                    Ok(None) => {}
                    Err(Error::Vulkan(
                        vk::Result::ERROR_OUT_OF_DEVICE_MEMORY
                        | vk::Result::ERROR_OUT_OF_POOL_MEMORY,
                    )) => {
                        direct::decline("storage-target-allocation");
                    }
                    Err(error) => return Err(error),
                }
            } else {
                direct::decline("encoded-plane-unmapped");
            }
        }
        let staged = (!seeded).then(|| packed.staged(&image.0.ctx)).transpose()?;
        let workspace = self.workspace(image)?;
        let uploads = packed
            .parts()
            .iter()
            .map(|part| {
                let plan = plan::Plan::new(image, format, part.region, 0, 0)?;
                if plan.bytes != part.bytes {
                    return Err(Error::Invalid("ASTC packed level extent"));
                }
                if let Some(staged) = &staged {
                    plan.capture(image, format, staged.slice(part.offset, part.bytes))
                } else {
                    plan.bind(plane.blocks(format, part.region)?.span)
                }
            })
            .collect::<Result<Vec<_>, _>>()?;
        let layers = if seeded {
            plan::LayerBatch::seeded(image, &uploads)
        } else {
            Vec::new()
        };
        Ok(InitialSeed::Copy {
            payload: Payload {
                workspace,
                format,
                uploads,
                layers,
            },
            mapped: seeded,
        })
    }

    fn direct_seed(
        &self,
        image: &Surface,
        format: Format,
        plane: &Plane,
    ) -> Result<Option<direct::Seed>, Error> {
        let pipeline = {
            let mut cached = self
                .direct
                .lock()
                .map_err(|_| Error::Invalid("ASTC direct decoder poisoned"))?;
            match &*cached {
                Some(pipeline) => pipeline.clone(),
                None => cached
                    .insert(Arc::new(direct::Pipeline::new(&image.0.ctx)?))
                    .clone(),
            }
        };
        direct::Seed::new(image, format, plane, pipeline)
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
            .strips
            .lock()
            .map_err(|_| Error::Invalid("ASTC decoder poisoned"))?;
        if let Some(cached) = &*cached {
            return Ok(cached.clone());
        }
        let workspace = Arc::new(Workspace::new(&image.0.ctx)?);
        *cached = Some(workspace.clone());
        let target = if workspace.bc7_blocks.is_some() {
            "BC7"
        } else {
            "RGBA8"
        };
        eprintln!(
            "nvn: ASTC LDR GPU decoder selected (target={target}); guest storage remains compressed"
        );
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

impl Payload {
    pub(crate) fn seed_addresses(&self) -> impl Iterator<Item = u64> + '_ {
        self.uploads.iter().map(|upload| {
            debug_assert!(upload.capture.is_none());
            upload.source.buffer.address + upload.source.offset
        })
    }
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
