//! Duration-based overview: retain queue/frame edges, not per-SVC telemetry.
use std::{
    io::{self, Write},
    sync::{
        OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

pub(super) fn texture_lineage() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| std::env::var("ZELDA_TEXTURE_LINEAGE").as_deref() == Ok("1"))
}

pub(super) fn duration() -> Result<Option<Duration>, String> {
    let Some(value) = std::env::var_os("ZELDA_FRAME_CAUSAL_WHOLE_SECONDS") else {
        return Ok(None);
    };
    let seconds = value.to_str().and_then(|value| value.parse::<u64>().ok());
    match seconds {
        Some(seconds @ 1..=120) => Ok(Some(Duration::from_secs(seconds))),
        _ => Err(format!(
            "invalid ZELDA_FRAME_CAUSAL_WHOLE_SECONDS={value:?}; expected 1..=120"
        )),
    }
}

pub(super) fn on_trigger(
    duration: Option<Duration>,
    trigger: Option<&std::path::Path>,
) -> Result<bool, String> {
    let Some(value) = std::env::var_os("ZELDA_FRAME_CAUSAL_WHOLE_ON_TRIGGER") else {
        return Ok(false);
    };
    if value.to_str() != Some("1") {
        return Err(format!(
            "invalid ZELDA_FRAME_CAUSAL_WHOLE_ON_TRIGGER={value:?}; expected 1 when present"
        ));
    }
    if duration.is_none() || trigger.is_none_or(|path| path.as_os_str().is_empty()) {
        return Err(
            "ZELDA_FRAME_CAUSAL_WHOLE_ON_TRIGGER requires valid WHOLE_SECONDS and nonempty ZELDA_FRAME_CAUSAL_TRIGGER".into()
        );
    }
    Ok(true)
}

pub(super) fn selected_guests(whole: Option<Duration>) -> Result<[Option<u64>; 2], String> {
    let Some(value) = std::env::var_os("ZELDA_FRAME_CAUSAL_GUEST") else {
        return Ok([None; 2]);
    };
    if whole.is_none() || texture_lineage() {
        return Err(
            "ZELDA_FRAME_CAUSAL_GUEST requires whole capture without texture lineage".into(),
        );
    }
    let invalid = || {
        format!(
            "invalid ZELDA_FRAME_CAUSAL_GUEST={value:?}; expected one or two distinct nonzero guest thread IDs"
        )
    };
    let mut guests = [None; 2];
    for (index, part) in value.to_str().ok_or_else(invalid)?.split(',').enumerate() {
        let id = part
            .parse::<u64>()
            .ok()
            .filter(|id| *id != 0)
            .ok_or_else(invalid)?;
        if index >= guests.len() || guests.contains(&Some(id)) {
            return Err(invalid());
        }
        guests[index] = Some(id);
    }
    Ok(guests)
}

fn span(kind: &str, narrow: bool) -> bool {
    if narrow {
        return matches!(
            kind,
            "replay_job" | "packet_capture" | "texture_source_visibility"
        );
    }
    matches!(
        kind,
        "replay_job"
            | "packet_analysis"
            | "packet_capture"
            | "native_enqueue"
            | "nvn_mapped_flush"
            | "nvn_metadata_wait"
            | "nvn_submit_owner"
            | "nvn_submit_realize"
            | "nvn_submit_detached"
            | "nvn_realization_wait"
            | "nvn_prepare_cold_image"
            | "present_slot_wait"
            | "nvn_parallel_preparation"
            | "nvn_parallel_preparation_job"
            | "nvn_preparation_owner_wait"
            | "nvn_issue"
            | "nvn_issue_aliases"
            | "nvn_input_plan_projection"
            | "nvn_input_capture"
            | "nvn_source_promotion"
            | "nvn_input_guards"
            | "nvn_predicate_admission"
            | "nvn_project_queued_words"
            | "nvn_stage_root_worker"
            | "nvn_cpu_gpu_wait"
            | "nvn_raw_observer_wait"
            | "nvn_native_page_admit"
            | "nvn_native_page_publish"
            | "nvn_native_page_device_wait"
            | "nvn_native_page_commit"
            | "nvn_queue_owner"
            | "nvn_gpu_park"
            | "completion"
            | "physical_proof"
            | "cpu_visibility_request"
            | "present_source"
            | "video_nv12"
            | "video_acquire"
            | "video_decoder_acquire"
            | "video_decode_submit"
            | "video_plane_copy"
            | "video_submit"
            | "wsi_acquire"
            | "wsi_present"
    )
}

fn event(kind: &str, narrow: bool) -> bool {
    if narrow {
        return matches!(
            kind,
            "span_begin"
                | "span_end"
                | "capture_start"
                | "guest_present_publication"
                | "guest_present_complete"
                | "present_enqueue"
                | "present_publication"
                | "replay_result"
                | "canonical_byte_dependency"
                | "texture_initialize"
                | "texture_produce"
                | "texture_use"
                | "texture_capture"
                | "texture_feed"
                | "texture_retire"
                | "texture_table_reuse"
                | "texture_depth_mask"
                | "nvn_texture_lane_producer"
                | "nvn_texture_lane_consumer"
                | "nvn_texture_lane_done"
                | "nvn_texture_lane_decline"
                | "nvn_texture_acquire_plan"
                | "nvn_texture_initial_prepared"
                | "nvn_texture_initial_consumer"
                | "nvn_texture_consumer_done"
                | "nvn_astc_direct_seed"
                | "nvn_astc_direct_decline"
                | "nvn_image_seed_capture"
                | "nvn_image_seed_realized"
                | "nvn_sampled_history_capture"
                | "nvn_sampled_history_decline"
                | "nvn_sampled_history_read"
                | "nvn_sampled_history_retire"
                | "nvn_sampled_history_usage"
                | "nvn_alias_image_replica"
                | "nvn_tile_alias_window"
                | "nvn_compressed_attachment_region"
                | "nvn_alias_transfers_accepted"
                | "nvn_graphics_transfer_retirement"
        );
    }
    matches!(
        kind,
        "span_begin"
            | "span_end"
            | "capture_start"
            | "guest_present_publication"
            | "guest_present_complete"
            | "guest_gate_handoff"
            | "guest_release_edge"
            | "nvn_submit_list_heads"
            | "guest_core_lease"
            | "guest_core_service"
            | "guest_integer_lease_services"
            | "guest_recorder_services"
            | "present_publication"
            | "present_complete"
            | "present_handoff"
            | "nvn_queued_present"
            | "wsi_acquired"
            | "wsi_unavailable"
            | "wsi_result"
            | "wsi_guest_disposition"
            | "job_enqueue"
            | "present_enqueue"
            | "replay_result"
            | "replay_cursor"
            | "job_native_binding"
            | "completion_result"
            | "physical_observed"
            | "event_wait"
            | "event_release"
            | "canonical_byte_dependency"
            | "ordered_scalar_readback"
            | "cpu_visibility_stage"
            | "cpu_visibility_release"
            | "cpu_copy_route"
            | "cpu_copy_prefix"
            | "cpu_native_fault_prefix"
            | "cpu_visibility_avoided"
            | "video_delivered"
            | "video_nv12_delivery"
            | "video_submit_result"
            | "video_acquire_result"
            | "nvn_video_seed"
            | "native_accept"
            | "nvn_flush_capture"
            | "nvn_mapped_upload_issue"
            | "nvn_ordered_encoding"
            | "nvn_ordered_batch"
            | "nvn_link_recording"
            | "nvn_tape_command_pool"
            | "nvn_tape_fragment_changes"
            | "nvn_tape_root_slots"
            | "nvn_ordered_material"
            | "nvn_word_projection"
            | "nvn_predicate_values"
            | "nvn_stage_preparation"
            | "nvn_material_retention"
            | "nvn_descriptor_residency"
            | "nvn_scalar_preparation"
            | "nvn_recording_owners"
            | "nvn_execution_plan"
            | "nvn_execution_topology"
            | "nvn_command_window"
            | "nvn_realization_head"
            | "nvn_launch_plan"
            | "nvn_launch_plan_budget"
            | "nvn_launch_provenance"
            | "nvn_stage_template"
            | "nvn_sparse_bank"
            | "nvn_view_effects"
            | "nvn_shared_image_loan"
            | "nvn_texture_lane_producer"
            | "nvn_texture_lane_consumer"
            | "nvn_texture_lane_done"
            | "nvn_texture_lane_decline"
            | "nvn_texture_acquire_plan"
            | "nvn_texture_initial_prepared"
            | "nvn_texture_initial_consumer"
            | "nvn_texture_consumer_done"
            | "nvn_astc_direct_seed"
            | "nvn_astc_direct_decline"
            | "nvn_alias_image_replica"
            | "nvn_tile_alias_window"
            | "nvn_compressed_attachment_region"
            | "nvn_alias_transfers_accepted"
            | "nvn_graphics_transfer_retirement"
            | "nvn_alias_geometry"
            | "nvn_input_plan"
            | "nvn_input_plan_prepared"
            | "nvn_input_plan_detached"
            | "nvn_resident_heap"
            | "nvn_physical_accesses"
            | "nvn_parallel_preparation"
            | "nvn_parallel_preparation_summary"
            | "nvn_list_mapping_revision"
            | "nvn_stage_mapping_revision"
            | "nvn_preparation_owner_wait"
            | "nvn_global_access_plan"
            | "nvn_global_access_admitted"
            | "nvn_global_window_loans"
            | "nvn_constant_footprints"
            | "nvn_alias"
            | "nvn_alias_authority_commit"
            | "nvn_submit_admitted"
            | "nvn_buffer_directory_snapshot"
            | "nvn_submit_first_prefix"
            | "nvn_submit_stream"
            | "nvn_submit_detached_summary"
            | "nvn_input_bytes"
            | "nvn_source_watch"
            | "nvn_input_authority"
            | "nvn_input_authority_range"
            | "nvn_input_authority_coverage"
            | "nvn_input_watch"
            | "nvn_input_watch_range"
            | "nvn_input_watch_range_coverage"
            | "nvn_pointer_wide_leaf"
            | "nvn_dma_buf_storage_candidate"
            | "nvn_dma_buf_storage_import"
            | "nvn_dma_buf_storage_accepted"
            | "nvn_prefix_accepted"
            | "nvn_prefix_block"
            | "nvn_prefix_edge"
            | "nvn_image_seed_capture"
            | "nvn_image_seed_realized"
            | "nvn_sampled_history_capture"
            | "nvn_sampled_history_decline"
            | "nvn_sampled_history_read"
            | "nvn_sampled_history_retire"
            | "nvn_sampled_history_usage"
            | "nvn_source_analysis_flight"
            | "nvn_predicate_consumer"
            | "nvn_predicate_device"
            | "nvn_predicate_transfer_body"
            | "nvn_query_output_cut"
            | "nvn_query_report_cohort"
            | "nvn_render_command_cut"
            | "nvn_predicate_private_setup"
            | "nvn_predicate_first_authority"
            | "nvn_predicate_preservation"
            | "nvn_issue_receipt"
            | "nvn_graphics_wait_cut"
            | "nvn_event"
            | "nvn_event_producer_point"
            | "nvn_cpu_event_observed"
            | "nvn_sync_wait_retained"
            | "nvn_event_device_signal"
            | "nvn_event_device_issue"
            | "nvn_event_device_wait"
            | "nvn_wait_with_body"
            | "nvn_wait_carried"
            | "nvn_host_point_accepted"
            | "nvn_host_point_decline"
            | "nvn_host_point_candidate"
            | "nvn_host_point_ready"
            | "nvn_native_point_loan"
            | "nvn_native_point_publish"
            | "nvn_cpu_host_release"
            | "nvn_cpu_host_release_lent"
            | "nvn_timestamp_host_release"
            | "nvn_fault_host_release"
            | "nvn_fault_release_loan"
            | "nvn_fault_bulk_release_loan"
            | "nvn_fault_publication"
            | "nvn_fault_cut_release"
            | "nvn_fault_cut_range"
            | "nvn_fault_release_demand"
            | "nvn_fault_release_budget"
            | "nvn_raw_host_visibility"
            | "nvn_raw_observer_probe"
            | "nvn_raw_writer_probe"
            | "nvn_cpu_signal"
            | "nvn_recording_ready"
            | "nvn_stage_data_ready"
            | "nvn_program_page"
            | "nvn_program_storage"
            | "vk_buffer_pool_pressure"
            | "nvn_allocate_memory"
            | "nvn_memory_pool"
            | "nvn_upload_arena"
            | "nvn_upload_pressure"
            | "nvn_submit_credit"
            | "nvn_recording_queue_capacity"
            | "nvn_recording_credit_budget"
            | "nvn_recording_required"
            | "nvn_data_publication"
            | "nvn_ordered_retention"
            | "nvn_tape_retention"
            | "nvn_tape_reclaim_admitted"
            | "nvn_tape_reclaim_allocation"
            | "nvn_projected_launch"
            | "nvn_map_memory"
            | "nvn_readback_arena"
            | "native_shader_store_load"
            | "nvn_pool_issue_retirement"
            | "nvn_publication_bytes"
            | "nvn_cpu_bulk_commit"
            | "nvn_queue_submit"
            | "nvn_command_chain_submit"
            | "nvn_vertex_issue"
            | "nvn_issue_cut"
            | "nvn_issue_idle_wait"
            | "nvn_retirement"
            | "nvn_predicate_prefix"
            | "nvn_cpu_observation_origin"
            | "nvn_cpu_operand_admission"
            | "nvn_mapped_invalidate"
            | "nvn_cpu_readback"
            | "nvn_readback_copy_groups"
            | "nvn_masked_color_clear"
            | "nvn_cpu_direct_raw"
            | "nvn_graphics_pso"
            | "nvn_compute_pso"
            | "native_dependencies"
            | "native_enqueue_result"
            | "gpu_clock"
            | "gpu_record"
            | "gpu_result"
            | "gpu_operation_record"
            | "sealed"
            | "missing_edge"
            | "preparation_requested"
            | "preparation_enqueue"
    )
}

pub(super) struct Focus {
    lead: Option<Duration>,
    narrow: AtomicBool,
}

impl Focus {
    pub(super) fn new(whole: Option<Duration>, on_trigger: bool) -> Result<Self, String> {
        let texture = texture_lineage();
        let lead = match std::env::var_os("ZELDA_FRAME_CAUSAL_TEXTURE_LEAD_SECONDS") {
            None => None,
            Some(value) => {
                let seconds = value.to_str().and_then(|value| value.parse::<u64>().ok());
                let duration = seconds
                    .filter(|&seconds| seconds > 0)
                    .map(Duration::from_secs);
                let Some(duration) = duration.filter(|&lead| {
                    on_trigger && !texture && whole.is_some_and(|whole| lead < whole)
                }) else {
                    return Err("texture lead requires whole-on-trigger, no fixed texture lineage, and a shorter positive duration than the whole capture".into());
                };
                Some(duration)
            }
        };
        Ok(Self {
            lead,
            narrow: AtomicBool::new(texture || lead.is_some()),
        })
    }

    pub(super) fn lead_seconds(&self) -> u64 {
        self.lead.map_or(0, |duration| duration.as_secs())
    }

    pub(super) fn narrow(&self) -> bool {
        self.narrow.load(Ordering::Relaxed)
    }

    pub(super) fn event(&self, kind: &str) -> bool {
        let narrow = self.narrow();
        event(kind, narrow)
            || (narrow
                && self.lead.is_some()
                && matches!(
                    kind,
                    "nvn_queue_submit"
                        | "nvn_global_access_plan"
                        | "nvn_prefix_edge"
                        | "nvn_source_analysis_flight"
                ))
    }

    pub(super) fn span(&self, kind: &str) -> bool {
        span(kind, self.narrow())
    }

    pub(super) fn widen(&self, start: Instant, file: &mut impl Write) -> io::Result<()> {
        if self.narrow() && self.lead.is_some_and(|lead| start.elapsed() >= lead) {
            let before = super::now_ns();
            self.narrow.store(false, Ordering::Release);
            let after = super::now_ns();
            writeln!(
                file,
                "# capture_focus full_open_before_ns={before} full_from_ns={after} missing_edges=preexisting_jobs_before_focus"
            )?;
        }
        Ok(())
    }
}
