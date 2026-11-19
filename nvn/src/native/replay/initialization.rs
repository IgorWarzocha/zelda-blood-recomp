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
        let native_fault_source = storage_fault::capture_source_from_env()?;
        let source_root = cache.join("native-source");
        let mut native_compiler = shader::native::Compiler::default();
        native_compiler.set_directory(&source_root);
        let mut native_compute_recipes = native_shader::recipes::Recipes::open(&source_root)?;
        native_compute_recipes
            .prepare_sampled_capacities(gpu.native_sampled_capacity_limit(false))?;
        let caps = gpu.compute_caps();
        Ok(Self {
            texture_owners,
            audit: audit::Audit::from_env()?,
            gpu,
            native_compiler,
            native_cold_compiler: Default::default(),
            native_compute_recipes,
            native_fault_source,
            native_pipelines: Default::default(),
            native_products: Default::default(),
            native_scalar_bounds: Default::default(),
            native_fault_mappings: Default::default(),
            native_input_admission: Default::default(),
            admission_windows: Default::default(),
            draw_bakes: Default::default(),
            native_draw_recipes: Default::default(),
            native_index_bounds: Default::default(),
            native_pipeline_counts: [0; 2],
            native_directories: Default::default(),
            native_image_plans: Default::default(),
            native_constants: Default::default(),
            native_texel_views: FastMap::default(),
            native_mesh_pairs: FastMap::default(),
            native_mesh_arguments: None,
            preparation_capture_only: capture_only,
            preparation: None,
            pools: Default::default(),
            readonly_storage: Default::default(),
            native_pointer_reads: Default::default(),
            next_id: 0,
            program: None,
            producer_command: None,
            producer_compute_key: None,
            producer_native_sources: Vec::new(),
            producer_native_pipeline: None,
            visual_capture: None,
            ubos: binding_arrays::filled([Range::default(); 18]),
            ssbos: binding_arrays::filled([Range::default(); 16]),
            roots: binding_arrays::filled([[0; 64]; 8]),
            native_bank_bytes: Default::default(),
            storage_alignment: caps.storage_alignment,
            faulted: false,
            textures: Default::default(),
            texture_cache: Default::default(),
            texture_coverage: FastMap::default(),
            texture_residents: Default::default(),
            bridge_scratch: Default::default(),
            graphics: graphics::State::default(),
            scene: Default::default(),
            images: images::Images::default(),
            window_origin_upper: false,
            depth_minus_w: true,
            queues: Default::default(),
            pending: FastMap::default(),
            copy_strides: [0; 2],
            counter_reports: Default::default(),
            submitted_counters: Vec::new(),
            release_events: Vec::new(),
            release_epoch: None,
            recording_mode: 0,
            reported_draw: false,
            reported_dispatch: false,
            recorded_publications: Default::default(),
            publications: Vec::new(),
            recorded_storage_faults: Vec::new(),
            storage_faults: Vec::new(),
            operation_textures: Default::default(),
            source_observation: Default::default(),
            source_epoch: 0,
            cpu_materialization_required: false,
            cpu_buffer_reads: Vec::new(),
            canonical_release_pending: false,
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
