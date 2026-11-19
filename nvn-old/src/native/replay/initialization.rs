//! Build replay ownership without executing any preparation or driver jobs.
use super::*;
use std::path::Path;

impl Executor {
    pub(super) fn unprepared(
        gpu: vk::GameRenderer,
        cache: &Path,
        texture_owners: crate::texture_lifetime::Owners,
        capture_only: bool,
    ) -> Result<Self, Error> {
        binding_arrays::report();
        let programs = native_shader::Programs::open(cache, &gpu)?;
        let caps = gpu.compute_caps();
        Ok(Self {
            texture_owners,
            audit: audit::Audit::from_env()?,
            programs,
            memory: Default::default(),
            gpu,
            native_scalar_bounds: Default::default(),
            native_fault_mappings: Default::default(),
            native_input_admission: Default::default(),
            buffer_inputs: Default::default(),
            native_index_bounds: Default::default(),
            native_pipeline_counts: [0; 2],
            native_directories: Default::default(),
            native_image_plans: Default::default(),
            native_constants: Default::default(),
            native_mesh_pairs: FastMap::default(),
            native_mesh_arguments: None,
            preparation_capture_only: capture_only,
            preparation: None,
            readonly_storage: Default::default(),
            native_pointer_reads: Default::default(),
            next_id: 0,
            producer_command: None,
            producer_compute_key: None,
            producer_native_sources: Vec::new(),
            producer_native_pipeline: None,
            visual_capture: None,
            storage_alignment: caps.storage_alignment,
            faulted: false,
            texture_coverage: FastMap::default(),
            bridge_scratch: Default::default(),
            scene: Default::default(),
            window_origin_upper: false,
            depth_minus_w: true,
            active: Default::default(),
            samplers: Default::default(),
            open: Default::default(),
            reported_draw: false,
            reported_dispatch: false,
            operation_textures: Default::default(),
            source_observation: Default::default(),
            source_epoch: 0,
            cpu_materialization_required: false,
            cpu_buffer_reads: Vec::new(),
            recording_budget_yield: None,
            guest_operation_recorded: false,
            canonical_pause: None,
            deferred_textures: Default::default(),
            image_consumers: Default::default(),
            command_cursor: None,
            queued_input_scope: None,
            preparing_image_consumer: false,
            workload: workload::Workload::from_env()?,
        })
    }
}
