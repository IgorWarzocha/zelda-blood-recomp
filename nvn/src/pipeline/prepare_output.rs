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
use platform::fast_hash::FastHashSet;
use std::sync::Arc;

use super::{BindingLayout, DeviceShaderStage, GraphicsRecipe, Pipeline};

/// Startup-only owner. Reuses one command buffer and scratch views by format.
/// No recording gets submitted or escapes this owner.
pub struct GraphicsPriming {
    preparation: crate::Preparation,
    pool: vk::CommandPool,
    command: vk::CommandBuffer,
    color: Option<ColorTargets>,
    depth: Option<TextureView>,
    indexed: Option<IndexedScratch>,
    primed_fragments: FastHashSet<FragmentPart>,
    primed_indexed: FastHashSet<vk::Pipeline>,
}

#[derive(Eq, Hash, PartialEq)]
struct FragmentPart {
    libraries: [vk::Pipeline; 2],
    write_mask: u8,
    blend_equation: [u8; 6],
    alpha_to_coverage: bool,
}

struct IndexedScratch {
    input: Arc<VertexInput>,
    // Same buffer, one offset for each observable address class.
    vertices: [Arc<[(u32, PhysicalSlice)]>; 3],
    indices: PhysicalSlice,
}

pub struct PrimedOutput {
    pipeline: Pipeline,
    raster: RasterValues,
    kind: OutputKind,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum OutputKind {
    ColorMesh,
    ColorIndexed,
    DepthMesh,
}

impl PrimedOutput {
    pub fn into_pipeline(self) -> Pipeline {
        self.pipeline
    }
}

impl GraphicsPriming {
    pub fn caps(&self) -> &crate::GpuCaps {
        self.preparation.caps()
    }

    /// Distinct supported output states actually recorded on this device.
    pub fn outputs_prepared(&self) -> usize {
        self.primed_fragments.len()
    }

    /// Install the ordinary guest executable and prime its exact output once
    /// on this device. The same recipe supplies installation and recording
    /// formats, so no caller can pair a live pipeline with another pass.
    pub fn install_output(
        &mut self,
        recipe: &GraphicsRecipe<'_>,
        stages: &[DeviceShaderStage<'_>],
        fingerprints: &[[u8; 32]],
        descriptors: &[BindingLayout],
        raster: RasterValues,
    ) -> Result<PrimedOutput, Error> {
        use vk::{Format as F, ShaderStageFlags as S};
        let mesh = stages.iter().any(|s| s.stage == S::MESH_EXT);
        if mesh {
            if !recipe.vertex_bindings.is_empty() || !recipe.vertex_attributes.is_empty() {
                return Err(Error::Invalid("authored mesh output has vertex input"));
            }
        } else {
            // The original indexed shading-rate pass has one shared, per-vertex
            // stream. These restrictions prove the address partition used below.
            let [binding] = recipe.vertex_bindings else {
                return Err(Error::Invalid("unsupported authored indexed stream"));
            };
            let [a, b] = recipe.vertex_attributes else {
                return Err(Error::Invalid("unsupported authored indexed attributes"));
            };
            if !self.caps().index8
                || !self.caps().dynamic_vertex_input
                || recipe.topology != vk::PrimitiveTopology::TRIANGLE_LIST
                || recipe.primitive_restart
                || binding.binding != 0
                || binding.stride != 16
                || binding.input_rate != vk::VertexInputRate::VERTEX
                || (a.binding, a.location, a.format, a.offset) != (0, 0, F::R16G16B16A16_SFLOAT, 0)
                || (b.binding, b.location, b.format, b.offset) != (0, 1, F::R16G16_SFLOAT, 12)
            {
                return Err(Error::Invalid("unsupported authored indexed fetch"));
            }
        }
        if stages.len() != 2
            || !stages
                .iter()
                .any(|s| s.stage == if mesh { S::MESH_EXT } else { S::VERTEX })
            || !stages.iter().any(|s| s.stage == S::FRAGMENT)
            || stages.iter().any(|s| !s.specialization.is_empty())
            || fingerprints.len() != stages.len()
            || recipe.colors.len() != 1
            || recipe.colors[0].format != F::R8_UINT
            || recipe.depth_format != F::UNDEFINED
            || recipe.stencil_format != F::UNDEFINED
            || recipe.raster.discard
            || raster.raster_discard
            || raster.samples != 1
            || raster.depth_test
            || raster.depth_write
            || raster.depth_bounds_enable
            || raster.stencil_test
            || raster.logic_op_enable
            || recipe.logic_op.is_some()
            || raster.color_blend_enable != 0
            || recipe.colors[0].blend.blend_enable != 0
            || raster.alpha_to_coverage
            || recipe.alpha_to_coverage
        {
            return Err(Error::Invalid(
                "unsupported authored shading-rate output profile",
            ));
        }
        if !mesh && self.indexed.is_none() {
            let input = VertexInput::new(
                &self.preparation,
                recipe.vertex_bindings,
                recipe.vertex_attributes,
            )?;
            self.indexed = Some(IndexedScratch::new(self.preparation.context(), input)?);
        }
        let (pipeline, libraries) = self.install(recipe, stages, fingerprints, descriptors)?;
        // Identical executable FS/FO libraries and effective dynamic output
        // equal the same epilog inputs on the inspected RADV path. There is
        // one bound integer slot, no depth/stencil, remap or multisampling.
        let key = FragmentPart {
            libraries: libraries.fragment,
            write_mask: raster.color_write_masks[0],
            blend_equation: raster.color_blend_equations[0],
            alpha_to_coverage: false,
        };
        let output = PrimedOutput {
            pipeline,
            raster,
            kind: if mesh {
                OutputKind::ColorMesh
            } else {
                OutputKind::ColorIndexed
            },
        };
        // One restricted indexed vertex declaration for this priming owner.
        // The identical pre-raster library fixes RADV's remaining VS key
        // inputs (stage, descriptor-use mask, wave size and NGG).
        let index = !mesh && !self.primed_indexed.contains(&libraries.pre_raster);
        if index || !self.primed_fragments.contains(&key) {
            self.record_output(&output, index, false)?;
            self.primed_fragments.insert(key);
            if index {
                self.primed_indexed.insert(libraries.pre_raster);
            }
        }
        Ok(output)
    }

    /// Prime both dynamic alpha-to-coverage states for the static D32 shadow
    /// pass. The caller qualifies the fragment's MRT0 alpha and absence of
    /// depth, stencil, sample-mask and dual-source exports.
    pub fn install_depth_mesh(
        &mut self,
        recipe: &GraphicsRecipe<'_>,
        stages: &[DeviceShaderStage<'_>],
        fingerprints: &[[u8; 32]],
        descriptors: &[BindingLayout],
        raster: RasterValues,
    ) -> Result<PrimedOutput, Error> {
        use vk::{Format as F, ShaderStageFlags as S};
        let stage_flags = stages
            .iter()
            .fold(S::empty(), |mask, stage| mask | stage.stage);
        if stages.len() != 3
            || stage_flags != S::TASK_EXT | S::MESH_EXT | S::FRAGMENT
            || stages.iter().any(|s| !s.specialization.is_empty())
            || fingerprints.len() != stages.len()
            || !self.caps().dynamic_state3.alpha_to_coverage_enable
            || !recipe.colors.is_empty()
            || recipe.depth_format != F::D32_SFLOAT
            || recipe.stencil_format != F::UNDEFINED
            || !recipe.vertex_bindings.is_empty()
            || !recipe.vertex_attributes.is_empty()
            || recipe.raster.discard
            || raster.raster_discard
            || raster.samples != 1
            || raster.stencil_test
            || raster.logic_op_enable
            || recipe.logic_op.is_some()
            || raster.color_blend_enable != 0
        {
            return Err(Error::Invalid(
                "unsupported authored depth mesh output profile",
            ));
        }
        let (pipeline, libraries) = self.install(recipe, stages, fingerprints, descriptors)?;
        let output = PrimedOutput {
            pipeline,
            raster,
            kind: OutputKind::DepthMesh,
        };
        for alpha_to_coverage in [false, true] {
            let key = FragmentPart {
                libraries: libraries.fragment,
                write_mask: 0,
                blend_equation: [0; 6],
                alpha_to_coverage,
            };
            if !self.primed_fragments.contains(&key) {
                self.record_output(&output, false, alpha_to_coverage)?;
                self.primed_fragments.insert(key);
            }
        }
        Ok(output)
    }

    fn install(
        &self,
        recipe: &GraphicsRecipe<'_>,
        stages: &[DeviceShaderStage<'_>],
        fingerprints: &[[u8; 32]],
        descriptors: &[BindingLayout],
    ) -> Result<(Pipeline, super::gpl::Libraries), Error> {
        let compiler = self.preparation.pipeline_compiler();
        let install = |cache_only| {
            compiler.create_graphics(
                recipe,
                stages,
                fingerprints,
                descriptors,
                vk::SampleCountFlags::TYPE_1,
                false,
                0,
                vk::FragmentShadingRateCombinerOpKHR::KEEP,
                true,
                None,
                false,
                cache_only,
            )
        };
        let (pipeline, libraries) = if compiler.caps().pipeline_cache_control {
            match install(true) {
                Err(Error::Vulkan(vk::Result::PIPELINE_COMPILE_REQUIRED)) => install(false),
                result => result,
            }
        } else {
            install(false)
        }?;
        Ok((
            pipeline,
            libraries.ok_or(Error::Invalid("authored output needs native GPL"))?,
        ))
    }

    /// Diagnostic second recording only. The caller observes RADV compilation
    /// independently; recording success alone does not prove absence of work.
    pub fn verify_output(&mut self, output: &PrimedOutput) -> Result<(), Error> {
        self.record_output(output, output.kind == OutputKind::ColorIndexed, false)?;
        if output.kind == OutputKind::DepthMesh {
            self.record_output(output, false, true)?;
        }
        Ok(())
    }

    fn record_output(
        &mut self,
        output: &PrimedOutput,
        all_indexed_residues: bool,
        alpha_to_coverage: bool,
    ) -> Result<(), Error> {
        if !Arc::ptr_eq(self.preparation.context(), &output.pipeline.0.ctx) {
            return Err(Error::WrongDevice);
        }
        let depth_only = output.kind == OutputKind::DepthMesh;
        if depth_only && self.depth.is_none() {
            self.depth = Some(scratch_view(
                &self.preparation,
                vk::Format::D32_SFLOAT,
                vk::ImageAspectFlags::DEPTH,
                vk::ImageUsageFlags::DEPTH_STENCIL_ATTACHMENT,
                vk::SampleCountFlags::TYPE_1,
            )?);
        }
        if !depth_only && self.color.is_none() {
            let view = scratch_view(
                &self.preparation,
                vk::Format::R8_UINT,
                vk::ImageAspectFlags::COLOR,
                vk::ImageUsageFlags::COLOR_ATTACHMENT,
                vk::SampleCountFlags::TYPE_1,
            )?;
            self.color = Some(ColorTargets::new(vec![Some(view)]));
        }
        let (area, viewport) = scratch_area();
        let mut raster = output.raster;
        raster.alpha_to_coverage = alpha_to_coverage;
        let mut draw = Draw {
            rate: None,
            colors: if depth_only {
                static EMPTY: std::sync::OnceLock<ColorTargets> = std::sync::OnceLock::new();
                EMPTY.get_or_init(|| ColorTargets::new(Vec::new())).clone()
            } else {
                self.color
                    .as_ref()
                    .expect("qualified color scratch")
                    .clone()
            },
            depth: depth_only.then(|| {
                self.depth
                    .as_ref()
                    .expect("qualified depth scratch")
                    .clone()
            }),
            stencil: None,
            area,
            viewport,
            scissor: area,
            raster_values: Some(raster),
            vertices: Arc::from([]),
            binding_layouts: Default::default(),
            vertex_input: None,
            index: None,
            args: DrawArgs::Mesh { groups: [1; 3] },
        };
        let ctx = self.preparation.context();
        if output.kind != OutputKind::ColorIndexed {
            return record_fragment_draw(ctx, self.command, &output.pipeline, &draw);
        }
        let scratch = self.indexed.as_ref().ok_or(Error::Invalid(
            "indexed output belongs to another priming owner",
        ))?;
        draw.vertex_input = Some(scratch.input.clone());
        draw.index = Some((scratch.indices.clone(), vk::IndexType::UINT8_EXT));
        draw.args = DrawArgs::Indexed(vk::DrawIndexedIndirectCommand {
            index_count: 3,
            instance_count: 1,
            ..Default::default()
        });
        let residues = if all_indexed_residues {
            &scratch.vertices[..]
        } else {
            &scratch.vertices[..1]
        };
        for vertices in residues {
            draw.vertices = vertices.clone();
            record_fragment_draw(ctx, self.command, &output.pipeline, &draw)?;
        }
        Ok(())
    }
}

impl IndexedScratch {
    fn new(ctx: &Arc<crate::context::Context>, input: VertexInput) -> Result<Self, Error> {
        let scratch = Buffer::new(ctx, 64, false)?;
        let slice = |offset, len| {
            PhysicalSlice::private(
                Span {
                    buffer: scratch.clone(),
                    offset,
                    len,
                },
                false,
            )
        };
        // Vulkan requires alignment to the 2-byte component size (no legacy
        // vertex attribute feature). RADV's format checks for the two original
        // attributes are modulo 8 and 4; component checks are modulo 2.
        // Residue 6 equals 2. All other dynamic prolog operands are invariant.
        let vertices = [0u64, 2, 4].map(|residue| {
            let offset = residue.wrapping_sub(scratch.address) & 7;
            Arc::from([(0, slice(offset, 48))])
        });
        Ok(Self {
            input: Arc::new(input),
            vertices,
            indices: slice(56, 3),
        })
    }
}

impl Drop for GraphicsPriming {
    fn drop(&mut self) {
        let ctx = self.preparation.context();
        unsafe { ctx.vk.destroy_command_pool(self.pool, None) };
    }
}

fn command_storage(
    ctx: &crate::context::Context,
) -> Result<(vk::CommandPool, vk::CommandBuffer), Error> {
    let d = &ctx.vk;
    let pool = unsafe {
        d.create_command_pool(
            &vk::CommandPoolCreateInfo::default()
                .queue_family_index(ctx.family)
                .flags(vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER),
            None,
        )
    }?;
    match unsafe {
        d.allocate_command_buffers(
            &vk::CommandBufferAllocateInfo::default()
                .command_pool(pool)
                .command_buffer_count(1),
        )
    } {
        Ok(commands) => Ok((pool, commands[0])),
        Err(error) => {
            unsafe { d.destroy_command_pool(pool, None) };
            Err(error.into())
        }
    }
}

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
    pub fn graphics_priming(&self) -> Result<GraphicsPriming, Error> {
        let ctx = self.context();
        let mut driver = vk::PhysicalDeviceDriverProperties::default();
        let mut properties = vk::PhysicalDeviceProperties2::default().push_next(&mut driver);
        unsafe {
            ctx.instance
                .get_physical_device_properties2(ctx.physical, &mut properties)
        };
        if driver.driver_id != vk::DriverId::MESA_RADV || !ctx.caps.graphics_pipeline_library {
            return Err(Error::Invalid(
                "authored fragment priming requires RADV GPL",
            ));
        }
        let (pool, command) = command_storage(ctx)?;
        Ok(GraphicsPriming {
            preparation: self.clone(),
            pool,
            command,
            color: None,
            depth: None,
            indexed: None,
            primed_fragments: FastHashSet::default(),
            primed_indexed: FastHashSet::default(),
        })
    }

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
        let view =
            |format, aspects, usage| scratch_view(self, format, aspects, usage, profile.samples);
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
        let (area, viewport) = scratch_area();
        let draw = Draw {
            rate: None,
            colors: ColorTargets::new(colors),
            depth: ds.clone().filter(|_| aspects.contains(A::DEPTH)),
            stencil: ds.filter(|_| aspects.contains(A::STENCIL)),
            area,
            viewport,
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
        let (pool, command) = command_storage(ctx)?;
        let result = record_fragment_draw(ctx, command, pipeline, &draw);
        unsafe { ctx.vk.destroy_command_pool(pool, None) };
        result
    }
}

fn scratch_view(
    preparation: &crate::Preparation,
    format: vk::Format,
    aspects: vk::ImageAspectFlags,
    usage: vk::ImageUsageFlags,
    samples: vk::SampleCountFlags,
) -> Result<TextureView, Error> {
    let surface = Image::allocate(
        preparation.context(),
        TextureInfo {
            format,
            kind: vk::ImageType::TYPE_2D,
            extent: [1, 1, 1],
            levels: 1,
            layers: 1,
            samples: samples.as_raw(),
            usage,
            flags: vk::ImageCreateFlags::empty(),
        },
    )?;
    preparation.texture_view(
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
}

fn scratch_area() -> (vk::Rect2D, vk::Viewport) {
    (
        vk::Rect2D::default().extent(vk::Extent2D {
            width: 1,
            height: 1,
        }),
        vk::Viewport::default().width(1.).height(1.).max_depth(1.),
    )
}

fn record_fragment_draw(
    ctx: &crate::context::Context,
    cmd: vk::CommandBuffer,
    pipeline: &Pipeline,
    draw: &Draw,
) -> Result<(), Error> {
    let p = &pipeline.0;
    let executable = pipeline.executable()?.ok_or(Error::Invalid(
        "fragment output preparation needs an installed pipeline",
    ))?;
    let heap = p.heap.as_ref().ok_or(Error::Invalid(
        "fragment output preparation needs the native descriptor heap",
    ))?;
    let declaration = p.raster_values.ok_or(Error::Invalid(
        "fragment output preparation needs dynamic raster state",
    ))?;
    let raster = draw
        .raster_values
        .as_ref()
        .expect("priming raster operands");
    declaration.check(raster, &ctx.caps)?;
    let snapshot = ctx
        .renderer
        .graphics_heap_snapshot(&heap.vk, &[], &[], &[], &[])
        .map_err(|e| Error::Loader(format!("fragment output descriptor heap: {e:?}")))?;
    let d = &ctx.vk;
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
        declaration.encode(raster, ctx, cmd, draw.colors.len(), None);
        draw.encode(ctx, cmd, p.dynamic_vertex_input, None);
        d.cmd_end_rendering(cmd);
        let ended = d.end_command_buffer(cmd);
        // No queue ever sees this command. Release its references before
        // dropping the snapshot, while keeping the recording allocation.
        let reset = d.reset_command_buffer(cmd, vk::CommandBufferResetFlags::empty());
        ended?;
        reset?;
    }
    Ok(())
}
