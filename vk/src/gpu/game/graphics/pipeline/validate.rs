use super::*;

enum AttributeFault {
    UndeclaredBinding,
    Format(vk::VertexInputAttributeDescription, vk::FormatFeatureFlags),
}

impl GraphicsCompiler {
    pub(super) fn validate_graphics(
        &self,
        spec: &GraphicsPipeline<'_>,
        native: Option<&super::super::super::native::NativePipelineOptions>,
        draw_parameters: bool,
    ) -> Result<(bool, bool, Vec<DescriptorBinding>, Vec<Result<u64, Error>>), Error> {
        if self.is_faulted() {
            return Err(Error::Device);
        }
        let mut failures = Vec::new();
        let mut first_error = None;
        macro_rules! reject {
            ($condition:expr, $error:expr, $predicate:literal) => {
                if $condition {
                    first_error.get_or_insert($error);
                    failures.push($predicate);
                }
            };
        }
        reject!(
            spec.raster.provoking_vertex_last && !self.logical.provoking_last,
            Error::Unsupported,
            "provoking_vertex_last requires enabled provoking-last feature"
        );
        reject!(
            spec.negative_one_to_one && !self.logical.depth_clip_control,
            Error::Unsupported,
            "negative_one_to_one requires enabled depth-clip-control feature"
        );
        reject!(
            !self.logical.shader_draw_parameters && draw_parameters,
            Error::Unsupported,
            "SPIR-V DrawParameters requires enabled shaderDrawParameters"
        );
        let limits = self.logical.limits;
        let samples = super::super::super::native::sample_count(
            native.map_or(1, |n| n.rasterization_samples),
        )?;
        reject!(
            spec.colors
                .iter()
                .all(|c| c.format == vk::Format::UNDEFINED)
                && spec.depth_format == vk::Format::UNDEFINED
                && spec.stencil_format == vk::Format::UNDEFINED
                && !limits
                    .framebuffer_no_attachments_sample_counts
                    .contains(samples),
            Error::Unsupported,
            "attachmentless rendering requires native single-sample rasterization support"
        );
        reject!(
            spec.colors.len() > limits.max_color_attachments as usize,
            Error::Unsupported,
            "color count <= max_color_attachments"
        );
        reject!(
            spec.vertex_bindings.len() > limits.max_vertex_input_bindings as usize,
            Error::Unsupported,
            "vertex binding count <= max_vertex_input_bindings"
        );
        reject!(
            spec.vertex_attributes.len() > limits.max_vertex_input_attributes as usize,
            Error::Unsupported,
            "vertex attribute count <= max_vertex_input_attributes"
        );
        reject!(
            spec.topology == vk::PrimitiveTopology::PATCH_LIST && native.is_none(),
            Error::Unsupported,
            "patch topology not supported"
        );
        reject!(
            spec.primitive_restart
                && !matches!(
                    spec.topology,
                    vk::PrimitiveTopology::LINE_STRIP
                        | vk::PrimitiveTopology::TRIANGLE_STRIP
                        | vk::PrimitiveTopology::TRIANGLE_FAN
                        | vk::PrimitiveTopology::LINE_STRIP_WITH_ADJACENCY
                        | vk::PrimitiveTopology::TRIANGLE_STRIP_WITH_ADJACENCY
                ),
            Error::Unsupported,
            "primitive restart requires supported strip/fan topology"
        );
        reject!(
            !spec.raster.line_width.is_finite()
                || spec.raster.line_width < limits.line_width_range[0]
                || spec.raster.line_width > limits.line_width_range[1],
            Error::Unsupported,
            "finite line width within device range"
        );
        reject!(
            spec.raster
                .depth_bias
                .is_some_and(|bias| !bias.iter().all(|v| v.is_finite())),
            Error::Unsupported,
            "finite raster depth bias"
        );
        let mut binding_index = false;
        let mut binding_stride = false;
        let mut duplicate_binding = false;
        let mut seen_bindings = Vec::with_capacity(spec.vertex_bindings.len());
        for binding in spec.vertex_bindings {
            binding_index |= binding.binding >= limits.max_vertex_input_bindings;
            binding_stride |= binding.stride > limits.max_vertex_input_binding_stride;
            if seen_bindings.contains(&binding.binding) {
                duplicate_binding = true;
            } else {
                seen_bindings.push(binding.binding);
            }
        }
        let mut location_limit = false;
        let mut offset_limit = false;
        let mut duplicate_locations = false;
        let mut locations = Vec::with_capacity(spec.vertex_attributes.len());
        let mut attribute_sizes = Vec::with_capacity(spec.vertex_attributes.len());
        let mut attribute_faults = Vec::new();
        for attribute in spec.vertex_attributes {
            location_limit |= attribute.location >= limits.max_vertex_input_attributes;
            offset_limit |= attribute.offset > limits.max_vertex_input_attribute_offset;
            duplicate_locations |= locations.contains(&attribute.location);
            locations.push(attribute.location);
            if !seen_bindings.contains(&attribute.binding) {
                attribute_faults.push(AttributeFault::UndeclaredBinding);
            }
            let features = self
                .logical
                .formats
                .format(attribute.format)
                .buffer_features;
            if !features.contains(vk::FormatFeatureFlags::VERTEX_BUFFER) {
                attribute_faults.push(AttributeFault::Format(*attribute, features));
            }
            // Native vertex support and the recorder's range arithmetic are
            // different contracts. Keep an unknown width as a draw verdict.
            attribute_sizes.push(super::super::vertex::format_size(attribute.format));
        }
        // Structural category faults precede per-row linkage/format faults.
        reject!(
            binding_index,
            Error::Pipeline,
            "vertex binding index < max_vertex_input_bindings"
        );
        reject!(
            binding_stride,
            Error::Pipeline,
            "vertex binding stride <= max_vertex_input_binding_stride"
        );
        reject!(
            location_limit,
            Error::Pipeline,
            "vertex attribute location < max_vertex_input_attributes"
        );
        reject!(
            offset_limit,
            Error::Pipeline,
            "vertex attribute offset <= max_vertex_input_attribute_offset"
        );
        reject!(
            duplicate_binding,
            Error::Pipeline,
            "unique vertex binding indices"
        );
        reject!(
            duplicate_locations,
            Error::Pipeline,
            "unique vertex attribute locations"
        );
        for fault in attribute_faults {
            match fault {
                AttributeFault::UndeclaredBinding => reject!(
                    true,
                    Error::Pipeline,
                    "vertex attribute references a declared binding"
                ),
                AttributeFault::Format(attribute, features) => {
                    reject!(
                        true,
                        Error::Unsupported,
                        "vertex attribute format supports VERTEX_BUFFER"
                    );
                    eprintln!(
                        "vk.pipeline_failure attribute={attribute:?} available_buffer_features={features:?}"
                    );
                }
            }
        }
        let mut stages_seen = vk::ShaderStageFlags::empty();
        for stage in spec.stages {
            reject!(
                !matches!(
                    stage.stage,
                    vk::ShaderStageFlags::VERTEX
                        | vk::ShaderStageFlags::FRAGMENT
                        | vk::ShaderStageFlags::MESH_EXT
                        | vk::ShaderStageFlags::TASK_EXT
                ) && !(native.is_some()
                    && matches!(
                        stage.stage,
                        vk::ShaderStageFlags::GEOMETRY
                            | vk::ShaderStageFlags::TESSELLATION_CONTROL
                            | vk::ShaderStageFlags::TESSELLATION_EVALUATION
                    )),
                Error::Unsupported,
                "shader stage supported"
            );
            reject!(
                stages_seen.intersects(stage.stage),
                Error::Unsupported,
                "shader stage appears only once"
            );
            reject!(
                stage.spirv.first() != Some(&0x07230203),
                Error::Shader,
                "shader has SPIR-V magic"
            );
            stages_seen |= stage.stage;
        }
        let mesh = stages_seen.contains(vk::ShaderStageFlags::MESH_EXT);
        let task = stages_seen.contains(vk::ShaderStageFlags::TASK_EXT);
        let tess = stages_seen.intersects(
            vk::ShaderStageFlags::TESSELLATION_CONTROL
                | vk::ShaderStageFlags::TESSELLATION_EVALUATION,
        );
        if let Some(options) = native {
            reject!(
                tess && (!stages_seen.contains(
                    vk::ShaderStageFlags::TESSELLATION_CONTROL
                        | vk::ShaderStageFlags::TESSELLATION_EVALUATION
                ) || spec.topology != vk::PrimitiveTopology::PATCH_LIST
                    || options.patch_control_points == 0
                    || options.patch_control_points > limits.max_tessellation_patch_size),
                Error::Pipeline,
                "native tessellation requires both stages, patch topology and supported patch size"
            );
            reject!(
                !tess
                    && (options.patch_control_points != 0
                        || spec.topology == vk::PrimitiveTopology::PATCH_LIST),
                Error::Pipeline,
                "patch state requires native tessellation stages"
            );
        }
        if mesh {
            reject!(
                self.logical.mesh.is_none() || (task && !self.logical.task),
                Error::Unsupported,
                "mesh/task stages require enabled mesh/task features"
            );
            reject!(
                stages_seen.intersects(
                    vk::ShaderStageFlags::VERTEX
                        | vk::ShaderStageFlags::GEOMETRY
                        | vk::ShaderStageFlags::TESSELLATION_CONTROL
                        | vk::ShaderStageFlags::TESSELLATION_EVALUATION
                ) || !spec.vertex_attributes.is_empty()
                    || !spec.vertex_bindings.is_empty()
                    || spec.primitive_restart,
                Error::Pipeline,
                "mesh pipeline excludes vertex stage, vertex input and primitive restart"
            );
        } else {
            reject!(
                !stages_seen.contains(vk::ShaderStageFlags::VERTEX) || task,
                Error::Shader,
                "nonmesh pipeline requires vertex stage and excludes task stage"
            );
        }
        reject!(
            spec.depth.test && spec.depth_format == vk::Format::UNDEFINED,
            Error::Pipeline,
            "enabled depth test requires defined depth format"
        );
        reject!(
            spec.depth.stencil && spec.stencil_format == vk::Format::UNDEFINED,
            Error::Pipeline,
            "enabled stencil test requires defined stencil format"
        );
        let mut bindings = spec.bindings.to_vec();
        bindings.sort_by_key(|b| b.binding);
        let runtime_arrays =
            native.is_some() && super::super::descriptors::runtime::enabled(&self.logical);
        let mut duplicate_bindings = false;
        let mut bad_count = false;
        let mut empty_stages = false;
        let mut foreign_stages = false;
        let mut bad_kind = false;
        let mut previous = None;
        for binding in &bindings {
            duplicate_bindings |= previous == Some(binding.binding);
            previous = Some(binding.binding);
            bad_count |= binding.count == 0
                && !(runtime_arrays
                    && super::super::descriptors::runtime::supported_kind(binding.kind));
            empty_stages |= binding.stages.is_empty();
            foreign_stages |= !stages_seen.contains(binding.stages);
            bad_kind |= !super::supported_descriptor(binding.kind);
        }
        reject!(
            duplicate_bindings,
            Error::Unsupported,
            "unique descriptor bindings"
        );
        reject!(
            bad_count,
            Error::Unsupported,
            "exact descriptor counts or enabled native heap sampled/sampler runtime arrays"
        );
        reject!(
            empty_stages,
            Error::Unsupported,
            "nonempty descriptor stage masks"
        );
        reject!(
            foreign_stages,
            Error::Unsupported,
            "descriptor stage masks subset of actual stages"
        );
        reject!(bad_kind, Error::Unsupported, "supported descriptor kinds");
        if let Some(error) = first_error {
            pipeline_failure(spec, "validate_graphics", &failures);
            eprintln!(
                "vk.pipeline_failure enabled_provoking_last={} enabled_depth_clip_control={} enabled_mesh={} enabled_task={} limits={limits:?}",
                self.logical.provoking_last,
                self.logical.depth_clip_control,
                self.logical.mesh.is_some(),
                self.logical.task
            );
            return Err(error);
        }
        Ok((mesh, task, bindings, attribute_sizes))
    }
}

pub(super) fn pipeline_failure(spec: &GraphicsPipeline<'_>, operation: &str, predicates: &[&str]) {
    eprintln!(
        "vk.pipeline_failure operation={operation} failed_predicates={predicates:?} topology={:?} primitive_restart={} sample_mask={:#x} alpha_to_coverage={} negative_one_to_one={} depth_format={:?} stencil_format={:?} logic_op={:?} blend_constants={:?}",
        spec.topology,
        spec.primitive_restart,
        spec.sample_mask,
        spec.alpha_to_coverage,
        spec.negative_one_to_one,
        spec.depth_format,
        spec.stencil_format,
        spec.logic_op,
        spec.blend_constants
    );
    let raster = &spec.raster;
    eprintln!(
        "vk.pipeline_failure raster polygon={:?} cull={:?} front={:?} depth_clamp={} discard={} depth_bias={:?} line_width={} provoking_vertex_last={}",
        raster.polygon,
        raster.cull,
        raster.front,
        raster.depth_clamp,
        raster.discard,
        raster.depth_bias,
        raster.line_width,
        raster.provoking_vertex_last
    );
    let depth = &spec.depth;
    eprintln!(
        "vk.pipeline_failure depth test={} write={} compare={:?} stencil={} front={:?} back={:?} vertex_bindings={:?} vertex_attributes={:?}",
        depth.test,
        depth.write,
        depth.compare,
        depth.stencil,
        depth.front,
        depth.back,
        spec.vertex_bindings,
        spec.vertex_attributes
    );
    for (index, color) in spec.colors.iter().enumerate() {
        eprintln!(
            "vk.pipeline_failure color[{index}] format={:?} blend={:?}",
            color.format, color.blend
        );
    }
    for (index, stage) in spec.stages.iter().enumerate() {
        eprintln!(
            "vk.pipeline_failure stage[{index}] kind={:?} spirv_words={} magic={:?}",
            stage.stage,
            stage.spirv.len(),
            stage.spirv.first()
        );
    }
    for binding in spec.bindings {
        eprintln!(
            "vk.pipeline_failure binding={} kind={:?} count={} stages={:?}",
            binding.binding, binding.kind, binding.count, binding.stages
        );
    }
}
