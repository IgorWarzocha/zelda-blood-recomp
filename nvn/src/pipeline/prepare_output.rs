//! Prime an exact fragment-output state on this logical device. Some Vulkan
//! drivers materialize shader parts when recording a draw, not at PSO creation.
use crate::{
    ColorTargets, Draw, DrawArgs, Error, PhysicalSlice, RasterValues, TextureInfo, TextureView,
    TextureViewInfo, VertexInput,
    allocation::{Buffer, Span},
    output::AttachmentStores,
    surface::Image,
};
use ash::vk;
use std::sync::Arc;

use super::Pipeline;

pub struct FragmentOutputProfile<'a> {
    pub colors: &'a [vk::Format],
    pub depth: vk::Format,
    pub stencil: vk::Format,
    pub samples: vk::SampleCountFlags,
    pub raster: RasterValues,
    pub bindings: &'a [vk::VertexInputBindingDescription],
    pub attributes: &'a [vk::VertexInputAttributeDescription],
}

impl crate::Preparation {
    /// Record, destroy and never submit a draw with the supplied output state.
    /// Storage only makes the recording well-formed; no shader reads it. RADV
    /// primes its device-local epilog here. Success on other drivers does not
    /// imply when they compile, and this does not qualify vertex prologs.
    ///
    /// # Safety
    /// The profile must match the pipeline's graphics interface and all baked
    /// state; its dynamic values must be legal for that interface and device.
    /// The pipeline must not require a fragment shading-rate attachment.
    pub unsafe fn prepare_fragment_output(
        &self,
        pipeline: &Pipeline,
        profile: &FragmentOutputProfile<'_>,
    ) -> Result<(), Error> {
        let ctx = self.context();
        let p = &pipeline.0;
        if !Arc::ptr_eq(ctx, &p.ctx) {
            return Err(Error::WrongDevice);
        }
        let executable = pipeline.executable()?.ok_or(Error::Invalid(
            "fragment output preparation needs an installed pipeline",
        ))?;
        let heap = p.heap.as_ref().ok_or(Error::Invalid(
            "fragment output preparation needs the native descriptor heap",
        ))?;
        let declaration = p.raster_values.ok_or(Error::Invalid(
            "fragment output preparation needs dynamic raster state",
        ))?;
        declaration.check(&profile.raster, &ctx.caps)?;
        if !p.stages.contains(vk::ShaderStageFlags::FRAGMENT)
            || profile.raster.raster_discard
            || profile.raster.samples as u32 != profile.samples.as_raw()
            || profile.depth != vk::Format::UNDEFINED
                && profile.stencil != vk::Format::UNDEFINED
                && profile.depth != profile.stencil
        {
            return Err(Error::Invalid(
                "incompatible fragment output preparation state",
            ));
        }
        if profile
            .bindings
            .iter()
            .any(|row| row.input_rate != vk::VertexInputRate::VERTEX)
        {
            return Err(Error::Invalid(
                "fragment output preparation lacks instance divisors",
            ));
        }
        let view = |format, aspects, usage| -> Result<TextureView, Error> {
            let surface = Image::allocate(
                ctx,
                TextureInfo {
                    format,
                    kind: vk::ImageType::TYPE_2D,
                    extent: [1, 1, 1],
                    levels: 1,
                    layers: 1,
                    samples: profile.samples.as_raw(),
                    usage,
                    flags: vk::ImageCreateFlags::empty(),
                },
            )?;
            self.texture_view(
                &surface,
                TextureViewInfo {
                    format,
                    kind: vk::ImageViewType::TYPE_2D,
                    aspects,
                    levels: 0..1,
                    layers: 0..1,
                    swizzle: [vk::ComponentSwizzle::IDENTITY; 4],
                    usage,
                },
            )
        };
        use vk::{Format, ImageAspectFlags as A, ImageUsageFlags as U};
        const UNDEFINED: Format = Format::UNDEFINED;
        let colors = profile
            .colors
            .iter()
            .map(|&format| {
                (format != UNDEFINED)
                    .then(|| view(format, A::COLOR, U::COLOR_ATTACHMENT))
                    .transpose()
            })
            .collect::<Result<Vec<_>, _>>()?;
        let aspects = (if profile.depth != UNDEFINED {
            A::DEPTH
        } else {
            A::empty()
        }) | if profile.stencil != UNDEFINED {
            A::STENCIL
        } else {
            A::empty()
        };
        let ds = (!aspects.is_empty())
            .then(|| {
                view(
                    if profile.depth != UNDEFINED {
                        profile.depth
                    } else {
                        profile.stencil
                    },
                    aspects,
                    U::DEPTH_STENCIL_ATTACHMENT,
                )
            })
            .transpose()?;
        let mesh = p.stages.contains(vk::ShaderStageFlags::MESH_EXT);
        let vertex_input = p
            .dynamic_vertex_input
            .then(|| VertexInput::new(self, profile.bindings, profile.attributes).map(Arc::new))
            .transpose()?;
        let vertices = if profile.bindings.is_empty() {
            Arc::from([])
        } else {
            let bytes = profile
                .attributes
                .iter()
                .map(|a| u64::from(a.offset) + 32)
                .max()
                .unwrap_or(32);
            let scratch = Buffer::new(ctx, bytes, false)?;
            profile
                .bindings
                .iter()
                .map(|b| {
                    (
                        b.binding,
                        PhysicalSlice::private(
                            Span {
                                buffer: scratch.clone(),
                                offset: 0,
                                len: bytes,
                            },
                            false,
                        ),
                    )
                })
                .collect()
        };
        let area = vk::Rect2D::default().extent(vk::Extent2D {
            width: 1,
            height: 1,
        });
        let draw = Draw {
            rate: None,
            colors: ColorTargets::new(colors),
            depth: ds.clone().filter(|_| aspects.contains(A::DEPTH)),
            stencil: ds.filter(|_| aspects.contains(A::STENCIL)),
            area,
            viewport: vk::Viewport::default().width(1.).height(1.).max_depth(1.),
            scissor: area,
            raster_values: Some(profile.raster),
            vertices,
            binding_layouts: Default::default(),
            vertex_input,
            index: None,
            args: if mesh {
                DrawArgs::Mesh { groups: [1, 1, 1] }
            } else {
                // RADV discards zero-count draws before materializing the part.
                DrawArgs::Direct(vk::DrawIndirectCommand {
                    vertex_count: 1,
                    instance_count: 1,
                    ..Default::default()
                })
            },
        };
        let snapshot = ctx
            .renderer
            .graphics_heap_snapshot(&heap.vk, &[], &[], &[], &[])
            .map_err(|e| Error::Loader(format!("fragment output descriptor heap: {e:?}")))?;
        let d = &ctx.vk;
        let pool = unsafe {
            d.create_command_pool(
                &vk::CommandPoolCreateInfo::default().queue_family_index(ctx.family),
                None,
            )
        }?;
        let result = (|| {
            let cmd = unsafe {
                d.allocate_command_buffers(
                    &vk::CommandBufferAllocateInfo::default()
                        .command_pool(pool)
                        .command_buffer_count(1),
                )
            }?[0];
            unsafe {
                d.begin_command_buffer(cmd, &vk::CommandBufferBeginInfo::default())?;
                d.cmd_bind_pipeline(cmd, vk::PipelineBindPoint::GRAPHICS, executable);
                snapshot.bind(cmd, &[0; 64], false);
                for target in draw
                    .colors
                    .iter()
                    .flatten()
                    .chain(draw.depth.as_ref().or(draw.stencil.as_ref()))
                {
                    target.surface().0.barrier_exact(
                        cmd,
                        true,
                        vk::PipelineStageFlags2::NONE,
                        vk::AccessFlags2::NONE,
                        vk::PipelineStageFlags2::ALL_GRAPHICS,
                        vk::AccessFlags2::MEMORY_READ | vk::AccessFlags2::MEMORY_WRITE,
                    );
                }
                draw.begin(ctx, cmd, AttachmentStores::default());
                declaration.encode(&profile.raster, ctx, cmd, profile.colors.len(), None);
                draw.encode(ctx, cmd, p.dynamic_vertex_input, None);
                d.cmd_end_rendering(cmd);
                d.end_command_buffer(cmd)?;
            }
            Ok(())
        })();
        unsafe { d.destroy_command_pool(pool, None) };
        result
    }
}
