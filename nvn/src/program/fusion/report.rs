//! Accepted work accounting shares the issued programme owners.
use super::*;

impl LinkedBatch {
    pub(super) fn accepted(&self, receipt: &Submission) {
        if platform::frame_trace::configured() {
            let physical = self.programs.len();
            let recording = &self.stats.recording;
            if platform::frame_trace::event_enabled("nvn_link_recording") {
                platform::frame_trace::event(
                    "nvn_link_recording",
                    format_args!(
                        "batch={} jobs={} singleton_cache_jobs={} oversize_jobs={} inline_jobs={} issuer_claims={} record_service_ns={} ordered_join_ns={} first_offer_ns={} finish_start_ns={} full_window={} full_window_claims={} full_window_claim_ns={} full_window_join_ns={} peak_pending_jobs={} peak_owned_input_bytes={} max_group_operations={} fragment_capacity_cuts={} operation_capacity_cuts={} encoding_cut={} terminal_recorded={} timeline={} accepted_ns={}",
                        receipt.value(),
                        recording.submitted,
                        recording.singleton_cache_jobs,
                        recording.oversize_jobs,
                        recording.inline_jobs,
                        recording.claimed,
                        recording.service_ns,
                        recording.join_ns,
                        recording.first_offer_ns,
                        recording.finish_start_ns,
                        recording.full,
                        recording.full_claims,
                        recording.full_claim_ns,
                        recording.full_join_ns,
                        recording.peak_jobs,
                        recording.peak_input_bytes,
                        self.stats.max_group_operations,
                        self.stats.fragment_capacity_cuts,
                        self.stats.operation_capacity_cuts,
                        recording.trace_cut,
                        recording.terminal_recorded.unwrap_or("no_pending"),
                        receipt.timeline.trace_id,
                        receipt.trace_accepted_ns,
                    ),
                );
            }
            let mut first_use = 0;
            let [read_acquires_removed, image_releases] =
                self.programs
                    .iter()
                    .fold([0, 0], |[reads, releases], program| {
                        let [r, w] = program.0.encoding().unwrap().image_publication;
                        [reads + r, releases + w]
                    });
            let mut rendering = [0u64; super::super::rendering::WORK];
            let mut draw_commands_removed = [0u64; 6];
            let mut cuts = [0u64; super::super::rendering::CUT_WORK];
            let mut query = [0u64; super::super::outputs::WORK];
            let mut reports = super::super::outputs::ReportWork::default();
            let mut dependencies = [0u64; 12];
            let mut copies = [0u64; 5];
            let mut generated = [0u64; 10];
            let mut generated_new = [0u64; 2];
            let mut generated_refusals = [0u64; 9];
            let mut native_work = [0u64; 10];
            let mut tapes = [0u64; super::super::tapes::WORK];
            let mut tape_changes = crate::generated::changes::Changes::default();
            let mut matched_companion_draws = 0;
            for program in self.programs.iter() {
                let encoding = program.0.encoding().unwrap();
                for (sum, value) in generated.iter_mut().zip(encoding.generated_work) {
                    *sum += value;
                }
                for (sum, value) in generated_refusals
                    .iter_mut()
                    .zip(encoding.generated_refusals)
                {
                    *sum += value;
                }
                if encoding.first_linked_use() {
                    for lease in &encoding._tapes {
                        if let Some(changes) = lease.changes.as_deref() {
                            tape_changes.merge(changes);
                            matched_companion_draws += lease.preprocess_draws();
                        }
                    }
                    first_use += 1;
                    tapes[43] += encoding.tape_work[43];
                    for (sum, value) in tapes[46..].iter_mut().zip(&encoding.tape_work[46..]) {
                        *sum += value;
                    }
                    for (at, value) in encoding.tape_work[..40].iter().copied().enumerate() {
                        if (29..32).contains(&at) || at == 39 {
                            tapes[at] = tapes[at].max(value);
                        } else {
                            tapes[at] += value;
                        }
                    }
                    generated_new[0] += encoding.generated_work[1];
                    generated_new[1] += encoding.generated_work[2];
                    for (sum, value) in native_work.iter_mut().zip(encoding.native_work) {
                        *sum += value;
                    }
                    for (sum, value) in draw_commands_removed
                        .iter_mut()
                        .zip(encoding.draw_commands_removed)
                    {
                        *sum += value;
                    }
                }
                tapes[44] += encoding.tape_work[44];
                tapes[45] += encoding.tape_work[45];
                for (sum, value) in tapes[40..43].iter_mut().zip(&encoding.tape_work[40..43]) {
                    *sum += value;
                }
                for (sum, value) in rendering.iter_mut().zip(encoding.rendering_work) {
                    *sum += value;
                }
                for (sum, value) in cuts.iter_mut().zip(encoding.rendering_cuts) {
                    *sum += value;
                }
                for (sum, value) in dependencies.iter_mut().zip(encoding.dependency_work) {
                    *sum += value;
                }
                for (sum, value) in copies.iter_mut().zip(encoding.copy_work) {
                    *sum += value;
                }
                for (at, value) in encoding.report_work.into_iter().enumerate() {
                    if at == 4 {
                        reports[at] = reports[at].max(value);
                    } else {
                        reports[at] += value;
                    }
                }
                for (at, value) in encoding.query_work.into_iter().enumerate() {
                    if at == 4 {
                        query[at] = query[at].max(value);
                    } else {
                        query[at] += value;
                    }
                }
            }
            if tapes[50..].iter().any(|&count| count != 0) {
                platform::frame_trace::event(
                    "nvn_tape_root_slots",
                    format_args!(
                        "batch={} slots={} written_bytes={} fallback_actions={} ordinal_slots={} ordinal_written_bytes={} ordinal_fallback_tables={}",
                        receipt.value(),
                        tapes[50],
                        tapes[51],
                        tapes[52],
                        tapes[53],
                        tapes[54],
                        tapes[55],
                    ),
                );
            }
            tape_changes.report(receipt.value(), matched_companion_draws);
            if cuts[7..].iter().any(|&count| count != 0) {
                platform::frame_trace::event(
                    "nvn_render_command_cut",
                    format_args!(
                        "batch={} compare={} gate_copy={} dispatch={} buffer_transfer={} image_transfer={} barrier={} island_entry={} island_body={} observation={} other={} preamble_rows={} preamble_dispatches={}",
                        receipt.value(),
                        cuts[7],
                        cuts[8],
                        cuts[9],
                        cuts[10],
                        cuts[11],
                        cuts[12],
                        cuts[13],
                        cuts[14],
                        cuts[15],
                        cuts[16],
                        cuts[17],
                        cuts[18],
                    ),
                );
            }
            if query[5..].iter().any(|&count| count != 0) {
                platform::frame_trace::event(
                    "nvn_query_output_cut",
                    format_args!(
                        "batch={} compare={} gate={} draw={} dispatch={} transfer={} alias_or_opaque={} observation={} barrier={} finish={} compare_fused={}",
                        receipt.value(),
                        query[5],
                        query[6],
                        query[7],
                        query[8],
                        query[9],
                        query[10],
                        query[11],
                        query[12],
                        query[13],
                        query[14],
                    ),
                );
            }
            if reports[7] != 0 || reports[9] != 0 {
                platform::frame_trace::event(
                    "nvn_query_report_cohort",
                    format_args!(
                        "batch={} parallel_chunks={} parallel_lanes={} alias_declines={}",
                        receipt.value(),
                        reports[7],
                        reports[8],
                        reports[9],
                    ),
                );
            }
            let [pipeline, viewport, scissor, vertex_input, vertex, index] = draw_commands_removed;
            let timestamp_copies = reports[super::super::outputs::TIMESTAMP_COPIES];
            platform::frame_trace::event(
                "nvn_ordered_batch",
                format_args!(
                    "batch={} logical={} physical={physical} linked={} reused={} recorded={} fused_members={} first_use={first_use} repeat_use={} shader_read_acquires_removed={read_acquires_removed} shader_read_releases={image_releases} source_linkable={} source_preencoded={} timestamp_sources={} scene_sources={} window_sources={} oversize_sources={} linked_preencoded={} grouped_recordings={} max_group_members={} fused_timestamp_sources={} record_wall_ns={} render_scopes={} render_continued={} image_scoped_acquires={} attachment_acquires_removed={} rate_conversions={} rate_reused={} color_store_none={} depth_store_none={} stencil_store_none={} rate_reopen_reused={} cut_target={} cut_image={} cut_buffer={} cut_query_output={} cut_command={} cut_finish={} cut_store_policy={} sample_reports={} timestamp_outputs={} sample_resets={} query_flushes={} max_pending_outputs={} report_chunks={} report_query_copies={} report_query_values={} report_table_bytes={} max_report_steps={} report_chunk_splits={} report_reduction_splits={} report_timestamp_copies={timestamp_copies} guest_barriers={} primitive_barriers={} fragment_barriers={} indirect_barriers={} cache_barriers={} deferred_barriers={} dependency_barriers={} barrier_scope_ends={} unknown_barriers={} tiled_actions={} tiled_flushes={} barrier_readonly_crossings={} copy_guest={} copy_uniform={} copy_operand={} copy_upload={} copy_helper={} pipeline_removed={pipeline} viewport_removed={viewport} scissor_removed={scissor} vertex_input_removed={vertex_input} vertex_bind_removed={vertex} index_bind_removed={index} generated_candidates={} generated_regions={} generated_draws={} generated_argument_bytes={} generated_unsupported={} generated_fixed_state_cuts={} generated_query_owner_cuts={} generated_dependency_cuts={} generated_singletons={} generated_record_leases={} generated_new_regions={} generated_new_draws={} generated_unsupported_args={} generated_dynamic_stride={} generated_vertex_bounds={} generated_index_bounds={} generated_duplicate_binding={} generated_resident_heap={} generated_push_bounds={} generated_primitive_restart={} generated_sparse_vertex_binding={} generated_native_recorded={} generated_native_reused={} generated_native_mixed={} generated_native_sampled={} generated_native_observed={} generated_native_no_region={} generated_native_identity={} generated_native_mismatch={} generated_native_sample_regions={} generated_native_predicate_copies={} tape_recorded={} tape_reused={} tape_draws={} tape_ops={} tape_input_bytes={} tape_written_bytes={} tape_capability={} tape_operation={} tape_arguments={} tape_storage={} tape_diagnostic={} tape_window={} tape_no_draw={} tape_no_clock={} tape_generated_decline={} tape_record_input_bytes={} tape_record_written_bytes={} tape_replay_input_bytes={} tape_replay_written_bytes={} tape_cache_empty={} tape_cache_shape={} tape_cache_graphics={} tape_cache_counter={} tape_cache_scope={} tape_cache_copy={} tape_cache_busy={} tape_cache_evicted={} tape_cache_returned={} tape_cache_unretained={} tape_cache_idle_bytes={} tape_cache_largest_bytes={} tape_cache_live_templates={} tape_cache_expired={} tape_cache_physical_returns={} tape_expired_pipeline={} tape_expired_heap={} tape_expired_view={} tape_expired_rate={} tape_expired_copy={} tape_cache_fixed_bytes={} tape_preprocess_commands={} tape_preprocess_draws={} tape_preprocess_reused_draws={} tape_exact_source_replays={} tape_dispatch_ops={} tape_image_replicas={} tape_new_argument_buffers={} tape_new_preprocess_buffers={} tape_new_action_requirements={} tape_new_draw_actions={}",
                    receipt.value(),
                    self.logical,
                    self.stats.linked,
                    self.stats.reused,
                    self.stats.recorded,
                    self.stats.fused,
                    physical - first_use,
                    self.stats.source_linkable,
                    self.stats.source_preencoded,
                    self.stats.timestamp_sources,
                    self.stats.scene_sources,
                    self.stats.window_sources,
                    self.stats.oversize_sources,
                    self.stats.linked_preencoded,
                    self.stats.grouped_recordings,
                    self.stats.max_group_members,
                    self.stats.fused_timestamp_sources,
                    self.stats.record_wall_ns,
                    rendering[0],
                    rendering[1],
                    rendering[2],
                    rendering[3],
                    rendering[4],
                    rendering[5],
                    rendering[6],
                    rendering[7],
                    rendering[8],
                    rendering[9],
                    cuts[0],
                    cuts[1],
                    cuts[2],
                    cuts[3],
                    cuts[4],
                    cuts[5],
                    cuts[6],
                    query[0],
                    query[1],
                    query[2],
                    query[3],
                    query[4],
                    reports[0],
                    reports[1],
                    reports[2],
                    reports[3],
                    reports[4],
                    reports[5],
                    reports[6],
                    dependencies[0],
                    dependencies[1],
                    dependencies[2],
                    dependencies[3],
                    dependencies[4],
                    dependencies[5],
                    dependencies[6],
                    dependencies[7],
                    dependencies[8],
                    dependencies[9],
                    dependencies[10],
                    dependencies[11],
                    copies[0],
                    copies[1],
                    copies[2],
                    copies[3],
                    copies[4],
                    generated[0],
                    generated[1],
                    generated[2],
                    generated[3],
                    generated[4],
                    generated[5],
                    generated[6],
                    generated[7],
                    generated[8],
                    generated[9],
                    generated_new[0],
                    generated_new[1],
                    generated_refusals[0],
                    generated_refusals[1],
                    generated_refusals[2],
                    generated_refusals[3],
                    generated_refusals[4],
                    generated_refusals[5],
                    generated_refusals[6],
                    generated_refusals[7],
                    generated_refusals[8],
                    native_work[0],
                    native_work[1],
                    native_work[2],
                    native_work[3],
                    native_work[4],
                    native_work[5],
                    native_work[6],
                    native_work[7],
                    native_work[8],
                    native_work[9],
                    tapes[0],
                    tapes[1],
                    tapes[2],
                    tapes[3],
                    tapes[4],
                    tapes[5],
                    tapes[6],
                    tapes[7],
                    tapes[8],
                    tapes[9],
                    tapes[10],
                    tapes[11],
                    tapes[12],
                    tapes[13],
                    tapes[14],
                    tapes[15],
                    tapes[16],
                    tapes[17],
                    tapes[18],
                    tapes[19],
                    tapes[20],
                    tapes[21],
                    tapes[22],
                    tapes[23],
                    tapes[24],
                    tapes[25],
                    tapes[26],
                    tapes[27],
                    tapes[28],
                    tapes[29],
                    tapes[30],
                    tapes[31],
                    tapes[32],
                    tapes[33],
                    tapes[34],
                    tapes[35],
                    tapes[36],
                    tapes[37],
                    tapes[38],
                    tapes[39],
                    tapes[40],
                    tapes[41],
                    tapes[42],
                    tapes[43],
                    tapes[44],
                    tapes[45],
                    tapes[46],
                    tapes[47],
                    tapes[48],
                    tapes[49],
                ),
            );
        }
    }
}
