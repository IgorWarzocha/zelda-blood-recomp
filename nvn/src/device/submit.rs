//! Accept retained programs and their deferred query reductions in queue order.
use super::*;
mod enqueue;
pub(in crate::device) use enqueue::BatchTimestamps;
pub(super) mod event_points;
mod imports {
    //! Opt-in accounting of the original imported owners in an accepted body.
    use crate::{Program, context::Context};
    use std::collections::HashSet;

    pub(super) fn accepted(ctx: &Context, batch: u64, programs: &[Program]) {
        const EVENT: &str = "nvn_dma_buf_storage_accepted";
        if ctx.renderer.graphics_storage_dma_buf().is_none()
            || !platform::frame_trace::event_enabled(EVENT)
        {
            return;
        }
        // This was already a diagnostic-only walk. Keep it behind that gate and
        // borrow actual physical owners rather than infer objects from BDA slices.
        // Import credits bound live buffers and allocations, including in-flight
        // old directories; repeated uses do not multiply their object counts.
        let mut slices = HashSet::new();
        let mut buffers = HashSet::new();
        let mut allocations = HashSet::new();
        let (mut uses, mut bytes, mut unique_bytes, mut allocation_bytes) =
            (0u64, 0u64, 0u64, 0u64);
        for range in programs.iter().flat_map(Program::imported_readonly_storage) {
            let span = &range.span;
            let buffer = &span.buffer;
            uses += 1;
            bytes += range.size();
            if slices.insert((buffer.handle, span.offset, range.size())) {
                unique_bytes += range.size();
            }
            buffers.insert(buffer.handle);
            if let Some(raw) = buffer.memory.imported_memory()
                && allocations.insert(raw)
            {
                allocation_bytes += buffer.memory.bytes;
            }
        }
        if uses != 0 {
            platform::frame_trace::event(
                EVENT,
                format_args!(
                    "owner={} batch={batch} uses={uses} declared_bytes={bytes} unique_slices={} unique_bytes={unique_bytes} buffers={} memory_objects={} allocation_bytes={allocation_bytes}",
                    ctx.renderer.trace_owner(),
                    slices.len(),
                    buffers.len(),
                    allocations.len(),
                ),
            );
        }
    }
}
mod observations;
mod waits;
use event_points::Cuts;
use waits::Waits;

impl Device {
    /// Accept one or more native programs in one driver call. No guest opcode dispatch.
    pub fn submit(&mut self, lists: &[Program]) -> Result<Submission, Error> {
        self.submit_after(lists, None)
    }

    /// Order the first consumer by its original graphics producer receipt.
    /// Texture-lane acquisitions remain at their own consuming positions.
    pub fn submit_after(
        &mut self,
        lists: &[Program],
        producer: Option<&Submission>,
    ) -> Result<Submission, Error> {
        self.submit_after_releasing(lists, producer, &[], &[], 0)
    }

    /// Exact current raw destinations selected by an original CPU observer.
    /// Only the actually blocked prefix can schedule extra producer work.
    /// The caller publishes visibility only after this submission is accepted.
    pub(crate) fn submit_after_releasing(
        &mut self,
        lists: &[Program],
        producer: Option<&Submission>,
        interior: &[(usize, Submission)],
        raw: &[crate::PhysicalSlice],
        blocked: usize,
    ) -> Result<Submission, Error> {
        self.submit_after_releasing_with_tail_release(
            lists, producer, interior, raw, blocked, false,
        )
    }

    pub(crate) fn submit_after_releasing_with_tail_release(
        &mut self,
        lists: &[Program],
        producer: Option<&Submission>,
        interior: &[(usize, Submission)],
        raw: &[crate::PhysicalSlice],
        blocked: usize,
        tail_host_raw_released: bool,
    ) -> Result<Submission, Error> {
        if lists.is_empty() {
            return Err(Error::Invalid("empty submission"));
        }
        let nominated = raw
            .get(..blocked)
            .ok_or(Error::Invalid("blocked host release prefix"))?;
        let mut waits = Waits::new(self, lists.len(), producer, interior)?;
        self.timeline.check_alive()?;
        let mut shaders = false;
        let mut timestamps = false;
        let mut scene = false;
        let mut exclusive = std::collections::HashSet::new();
        let mut completed = None;
        for p in lists {
            if !Arc::ptr_eq(&p.0.ctx, &self.ctx) {
                return Err(Error::WrongDevice);
            }
            p.0.validate(&self.maps)?;
            if !p.0.uploads_ready()? {
                return Err(Error::Invalid("issuing uninitialized native shader data"));
            }
            let encoding = p.0.encoding()?;
            if let Some(prior) = encoding.generated_use() {
                for command in encoding.generated_commands() {
                    if !exclusive.insert(command) {
                        return Err(Error::Invalid(
                            "duplicate generated command buffer in submission",
                        ));
                    }
                }
                if prior != 0 {
                    let progress = match completed {
                        Some(value) => value,
                        None => {
                            let value = self.timeline.completed()?;
                            completed = Some(value);
                            value
                        }
                    };
                    if prior > progress {
                        return Err(Error::Invalid(
                            "generated command buffer is still executing",
                        ));
                    }
                }
            }
            if let Some(prior) = encoding.pending_host_query_reset() {
                if prior != 0 {
                    let progress = match completed {
                        Some(value) => value,
                        None => {
                            let value = self.timeline.completed()?;
                            completed = Some(value);
                            value
                        }
                    };
                    if prior > progress {
                        self.timeline.wait_value(prior)?;
                        completed = Some(prior);
                    }
                }
                encoding.retire_host_reset_queries(u64::MAX);
            }
            shaders |= encoding.has_shaders;
            timestamps |= encoding.has_timestamps();
            scene |= encoding.has_scene();
        }
        let init = if self.new_images.is_empty() {
            None
        } else {
            Some(self.compile(|r| {
                r.ops.extend(
                    self.new_images
                        .iter()
                        .filter_map(std::sync::Weak::upgrade)
                        .map(|img| crate::commands::Op::InitializeImage(crate::Surface(img))),
                );
                Ok(())
            })?)
        };
        let timestamp_spans = self.host_timestamps.destinations(lists);
        let released_timestamps = if timestamp_spans.is_empty() {
            None
        } else {
            Some(
                timestamp_spans
                    .iter()
                    .map(|span| span.buffer.address + span.offset)
                    .collect::<Arc<[_]>>(),
            )
        };
        for slice in raw {
            if !slice.has_raw_host_mapping() || !Arc::ptr_eq(&slice.span.buffer.ctx, &self.ctx) {
                return Err(Error::Invalid("invalid observed raw release"));
            }
        }
        let release_ranges = timestamp_spans.len() + raw.len();
        let needs_host_import_release =
            !tail_host_raw_released && release_ranges == 0 && writes_host_imported(lists);
        let (host_visibility, release_recorded) =
            if (release_ranges != 0 && !tail_host_raw_released) || needs_host_import_release {
                let (program, recorded) = self.raw_host_release(
                    timestamp_spans
                        .into_iter()
                        .chain(raw.iter().map(|s| &s.span)),
                )?;
                (Some(program), recorded)
            } else {
                (None, false)
            };
        waits.remap(|index| {
            if index == 0 {
                0
            } else {
                index + usize::from(init.is_some())
            }
        });
        let samples = self.samples.prepare(
            self,
            init.iter()
                .chain(lists.iter())
                .chain(host_visibility.iter()),
            waits.positions(),
        )?;
        let event_count = samples
            .programs
            .iter()
            .filter(|program| program.event_signal_address().is_some())
            .count();
        let observation_programs = samples.programs.len() - usize::from(host_visibility.is_some());
        let (tail, host_points) = self.prepare_host_points(
            &samples.programs[..observation_programs],
            nominated,
            event_count,
        )?;
        let point_count = event_count
            + host_points
                .iter()
                .filter(|point| point.needs_timeline())
                .count();
        let mut buffers = Vec::with_capacity(samples.programs.len());
        let mut seed_groups = Vec::new();
        let mut event_cuts = Cuts::default();
        {
            let mut position = waits.positions();
            let mut next_point = host_points.iter().peekable();
            for (index, program) in samples.programs.iter().enumerate() {
                let before = buffers.len();
                position(index, before);
                let encoding = program.0.encoding()?;
                if !encoding.seed_images.is_empty() {
                    seed_groups.push((before, encoding.seed_images.as_slice()));
                }
                event_cuts.begin_program(encoding.has_shaders);
                for (command_index, command) in encoding.commands().enumerate() {
                    buffers.push(vk::CommandBufferSubmitInfo::default().command_buffer(command));
                    if command_index + 1 == encoding.command_count()
                        && let Some(address) = program.event_signal_address()
                    {
                        event_cuts.record_event(address, buffers.len());
                    }
                    if let Some(point) = next_point.next_if(|point| {
                        point.after == index + 1 && point.after_command == command_index + 1
                    }) {
                        buffers.push(
                            vk::CommandBufferSubmitInfo::default().command_buffer(point.command()),
                        );
                        if point.needs_timeline() {
                            event_cuts.record_host(point.clone(), buffers.len());
                        }
                    }
                }
                if host_visibility.is_some() && index + 1 == samples.programs.len() {
                    event_cuts.set_trailing_aux(buffers.len() - before);
                }
            }
            if next_point.next().is_some() || event_cuts.len() != point_count {
                return Err(Error::Invalid("producer point lost its original position"));
            }
            let end = samples.programs.len();
            position(end, buffers.len());
        }
        let host_point_commands = host_points.len();
        let program_commands = buffers.len() - host_point_commands;
        if scene {
            for program in lists {
                program.0.encoding()?.claim_scene()?;
            }
        }
        let programs = samples.programs.len();
        let mut diagnostics = Vec::new();
        if self.preparation.0.fault.tracing() {
            for program in &samples.programs {
                program.submission_diagnostics(&mut diagnostics);
            }
        }
        let seed_acquire = self.seed_acquires(seed_groups.into_iter())?;
        let waits = waits.into_inner();
        let wait_positions = waits.len();
        let host_points: Arc<[_]> = host_points.into();
        let mut receipt = match self.enqueue_seed_consumer(
            buffers,
            seed_acquire,
            event_cuts,
            waits,
            shaders,
            timestamps,
            diagnostics,
        ) {
            Ok(receipt) => receipt,
            Err(error) => {
                if matches!(error, Error::Vulkan(vk::Result::ERROR_DEVICE_LOST)) {
                    self.host_points.retain(u64::MAX, host_points);
                    self.pending
                        .extend(samples.programs.into_iter().map(|p| (u64::MAX, p)));
                }
                return Err(error);
            }
        };
        debug_assert_eq!(receipt.value(), tail);
        if !host_points.is_empty() {
            for point in host_points.iter() {
                platform::frame_trace::event(
                    "nvn_host_point_accepted",
                    format_args!(
                        "batch={} after_program={} after_command={} suffix_programs={} suffix_commands={} report_bytes={} timeline_point={}",
                        receipt.value(),
                        point.after,
                        point.after_command,
                        observation_programs - point.after,
                        point.suffix_commands,
                        point.report_bytes,
                        point.needs_timeline(),
                    ),
                );
            }
            self.host_points
                .retain(receipt.value(), host_points.clone());
            receipt.host_points = Some(host_points);
        }
        receipt.released_timestamps = released_timestamps;
        if release_ranges != 0 || tail_host_raw_released || needs_host_import_release {
            self.host_raw_cut = Some(receipt.clone());
            if release_ranges != 0 {
                trace_raw_host_release(receipt.value(), release_ranges, release_recorded);
            }
        }
        if let Some(producer) = producer {
            platform::frame_trace::event(
                "nvn_wait_with_body",
                format_args!("producer={} batch={}", producer.value(), receipt.value()),
            );
        }
        if !interior.is_empty() {
            platform::frame_trace::event(
                "nvn_graphics_wait_cut",
                format_args!(
                    "batch={} original_edges={} accepted_positions={wait_positions}",
                    receipt.value(),
                    interior.len()
                ),
            );
        }
        imports::accepted(&self.ctx, receipt.value(), &samples.programs);
        platform::frame_trace::event(
            "nvn_command_chain_submit",
            format_args!(
                "batch={} original_programs={} issued_programs={programs} program_commands={program_commands} generated_commands={} probe_commands=0 host_point_commands={host_point_commands} timeline={} accepted_ns={}",
                receipt.value,
                lists.len(),
                exclusive.len(),
                self.timeline.trace_id,
                receipt.trace_accepted_ns,
            ),
        );
        if platform::frame_trace::active() {
            let mut work = crate::program::WorkSummary::default();
            for p in &samples.programs {
                if let Ok(enc) = p.0.encoding() {
                    work.add(&enc.work);
                }
            }
            platform::frame_trace::event(
                "nvn_recorded_work",
                format_args!(
                    "batch={} rp={} rp_cont={} cuts={} cut_target={} cut_img={} cut_buf={} cut_query={} cut_cmd={} cut_fin={} queries={} q_flushes={} q_reports={} q_ts={} q_resets={} r_disp={} wait_copies={} q_vals={} entry_bar={} buf_bar={} dep_bar={} img_rel={} native_cold={} native_reused={}",
                    receipt.value,
                    work.rendering_instances,
                    work.rendering_continued,
                    work.rendering_cuts,
                    work.cut_target,
                    work.cut_image_dep,
                    work.cut_buffer_dep,
                    work.cut_query,
                    work.cut_command,
                    work.cut_finish,
                    work.sample_queries,
                    work.query_flushes,
                    work.sample_reports,
                    work.timestamps,
                    work.sample_resets,
                    work.report_dispatches,
                    work.wait_copies,
                    work.query_values,
                    work.entry_barriers,
                    work.buffer_barriers,
                    work.dep_barriers,
                    work.image_releases,
                    work.native_cold,
                    work.native_reused,
                ),
            );
            platform::frame_trace::event(
                "nvn_recorded_work_detail",
                format_args!(
                    "batch={} cmd_cmp={} cmd_gate={} cmd_disp={} cmd_buf={} cmd_img={} cmd_bar={} cmd_isl={} cmd_obs={} cmd_oth={} q_cmp={} q_gate={} q_draw={} q_disp={} q_xfer={} q_op={} q_obs={} q_bar={} q_fin={} d_guest={} d_prim={} d_frag={} d_ind={} d_cache={} d_def={} d_end={} d_tiled={} d_tflush={} d_ro={} sp_skip={} sp_bin={} sp_prec={} c_disp={} c_ind={} c_tile={} c_astc={} c_copy={} c_clear={} c_scene={}",
                    receipt.value,
                    work.cmd_cuts[0],
                    work.cmd_cuts[1],
                    work.cmd_cuts[2],
                    work.cmd_cuts[3],
                    work.cmd_cuts[4],
                    work.cmd_cuts[5],
                    work.cmd_cuts[6] + work.cmd_cuts[7],
                    work.cmd_cuts[8],
                    work.cmd_cuts[9],
                    work.query_causes[0],
                    work.query_causes[1],
                    work.query_causes[2],
                    work.query_causes[3],
                    work.query_causes[4],
                    work.query_causes[5],
                    work.query_causes[6],
                    work.query_causes[7],
                    work.query_causes[8],
                    work.dep_detail[0],
                    work.dep_detail[1],
                    work.dep_detail[2],
                    work.dep_detail[3],
                    work.dep_detail[4],
                    work.dep_detail[5],
                    work.dep_detail[7],
                    work.dep_detail[9],
                    work.dep_detail[10],
                    work.dep_detail[11],
                    work.sample_policies[0],
                    work.sample_policies[1],
                    work.sample_policies[2],
                    work.op_work[0],
                    work.op_work[1],
                    work.op_work[2],
                    work.op_work[3],
                    work.op_work[4],
                    work.op_work[5],
                    work.op_work[6],
                ),
            );
            if work.rendering_instances == 0 && (work.op_work[0] + work.op_work[1]) > 0 {
                let mut desc = String::new();
                for p in &samples.programs {
                    p.append_compute_trace(&mut desc);
                }
                if !desc.is_empty() {
                    platform::frame_trace::event(
                        "nvn_compute_batch",
                        format_args!("batch={} dispatches={desc}", receipt.value),
                    );
                }
            }
        }
        self.new_images.clear();
        self.pending.extend(
            self.samples
                .accept(samples)
                .into_iter()
                .map(|p| (receipt.value, p)),
        );
        for (index, p) in lists.iter().enumerate() {
            p.0.encoding().unwrap().accepted(&receipt, index);
        }
        self.ctx
            .work
            .programs
            .fetch_add(programs as u64, Ordering::Relaxed);
        Ok(receipt)
    }
}

fn writes_host_imported(lists: &[Program]) -> bool {
    use crate::commands::Op;
    if !crate::allocation::host_import::has_live_slabs() {
        return false;
    }
    for p in lists {
        for op in p.0.ops() {
            let mut found = false;
            match op {
                Op::Compare(c) => found = c.result().buffer.memory.is_host_imported(),
                Op::EventSignal(s) => found = s.destination.buffer.memory.is_host_imported(),
                Op::Timestamp(r) | Op::SampleReport(_, r) => {
                    found = r.dst.buffer.memory.is_host_imported();
                }
                Op::TileTransfer(t) if !t.to_image() => {
                    t.visit_raw(|span| found |= span.buffer.memory.is_host_imported());
                }
                Op::ReadBlocks(b) => found = b.target.buffer.memory.is_host_imported(),
                Op::Regions(r) if r.read => {
                    r.buffer_spans(|span| found |= span.buffer.memory.is_host_imported());
                }
                Op::Copy { dst, .. } | Op::Fill { dst, .. } => {
                    found = dst.buffer.memory.is_host_imported();
                }
                Op::CopyRegions(c) => {
                    c.visit(|_, dst| found |= dst.buffer.memory.is_host_imported());
                }
                Op::Launch(launch) => {
                    if launch.shader_storage_writes() {
                        found = true;
                    } else {
                        launch.visit_buffer_uses(|u| {
                            found |= u.scope.write && u.span.buffer.memory.is_host_imported();
                        });
                    }
                }
                _ => {}
            }
            if found {
                return true;
            }
        }
    }
    false
}
