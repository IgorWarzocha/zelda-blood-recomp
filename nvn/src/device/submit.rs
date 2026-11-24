//! Accept retained programs and their deferred query reductions in queue order.
use super::*;
mod enqueue;
pub(super) mod event_points;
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
        self.ctx.preflight_memory(0)?;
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
        let (host_visibility, release_recorded) = if release_ranges != 0 {
            let (program, recorded) = self.raw_host_release(
                timestamp_spans
                    .into_iter()
                    .chain(raw.iter().map(|s| &s.span)),
            )?;
            (Some(program), recorded)
        } else {
            (None, false)
        };
        let mut cuts = self.window_trace.prepare_cuts(self, lists);
        waits.remap(|index| {
            if index == 0 {
                cuts.before(0)
            } else {
                cuts.before(index) + usize::from(init.is_some())
            }
        });
        let ordered = cuts.interleave(lists);
        let samples = self.samples.prepare(
            self,
            init.iter()
                .chain(ordered.iter())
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
        let probe = if self.probe.generation.is_some() {
            self.probe.begin(&self.ctx, &samples.programs, tail)?
        } else {
            None
        };
        let probe_prefix = |index| if probe.is_some() { index } else { 0 };
        let mut buffers = Vec::with_capacity(samples.programs.len());
        let mut seed_groups = Vec::new();
        let mut event_cuts = Cuts::default();
        {
            let mut position = waits.positions();
            let mut next_point = host_points.iter().peekable();
            for (index, program) in samples.programs.iter().enumerate() {
                let before = buffers.len() + probe_prefix(index);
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
                        event_cuts.record_event(address, buffers.len() + probe_prefix(index + 1));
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
            }
            if next_point.next().is_some() || event_cuts.len() != point_count {
                return Err(Error::Invalid("producer point lost its original position"));
            }
            let end = samples.programs.len();
            position(end, buffers.len() + probe_prefix(end));
        }
        let before_probe = buffers.len();
        let host_point_commands = host_points.len();
        let program_commands = before_probe - host_point_commands;
        if let Some(sample) = &probe {
            sample.interleave(&mut buffers);
        }
        let probe_commands = buffers.len() - before_probe;
        if scene {
            for program in lists {
                program.0.encoding()?.claim_scene()?;
            }
        }
        let programs = samples.programs.len();
        let mut diagnostics = Vec::new();
        if self.preparation.0.fault.tracing() || crate::argument_probe_enabled() {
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
                self.probe.discard_lineage();
                if matches!(error, Error::Vulkan(vk::Result::ERROR_DEVICE_LOST)) {
                    self.host_points.retain(u64::MAX, host_points);
                    self.pending
                        .extend(samples.programs.into_iter().map(|p| (u64::MAX, p)));
                    if let Some(sample) = probe {
                        self.probe.retain(u64::MAX, sample);
                    }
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
        if release_ranges != 0 {
            self.host_raw_cut = Some(receipt.clone());
            trace_raw_host_release(receipt.value(), release_ranges, release_recorded);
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
        self.raw_observer_probe.accepted(receipt.value(), lists);
        const IMPORTS: &str = "nvn_dma_buf_storage_accepted";
        if self.graphics_storage_dma_buf().is_some()
            && platform::frame_trace::event_enabled(IMPORTS)
        {
            let mut uses = 0u64;
            let mut bytes = 0u64;
            let owners: std::collections::HashSet<_> = samples
                .programs
                .iter()
                .flat_map(Program::imported_readonly_storage)
                .inspect(|&(_, size)| {
                    uses += 1;
                    bytes += size;
                })
                .collect();
            if uses != 0 {
                let unique_bytes = owners.iter().map(|&(_, size)| size).sum::<u64>();
                platform::frame_trace::event(
                    IMPORTS,
                    format_args!(
                        "batch={} uses={uses} declared_bytes={bytes} unique_slices={} unique_bytes={unique_bytes}",
                        receipt.value(),
                        owners.len()
                    ),
                );
            }
        }
        platform::frame_trace::event(
            "nvn_command_chain_submit",
            format_args!(
                "batch={} original_programs={} issued_programs={programs} program_commands={program_commands} generated_commands={} probe_commands={probe_commands} host_point_commands={host_point_commands}",
                receipt.value,
                lists.len(),
                exclusive.len(),
            ),
        );
        if let Some(sample) = probe {
            self.probe.retain(receipt.value, sample);
        }
        self.new_images.clear();
        if let Some(trace) = &mut self.world_trace {
            trace.accepted(receipt.value, &samples.programs);
        }
        if let Some(trace) = &self.postprocess_lineage {
            trace.accepted(receipt.value, &samples.programs);
        }
        if crate::program::vertex_issue::enabled()
            && platform::frame_trace::event_enabled(crate::program::vertex_issue::EVENT)
        {
            crate::program::vertex_issue::accepted(receipt.value, &samples.programs);
        }
        self.pending.extend(
            self.samples
                .accept(samples)
                .into_iter()
                .map(|p| (receipt.value, p)),
        );
        let window_trace = &mut self.window_trace;
        let trace_active = window_trace.active();
        for (index, p) in lists.iter().enumerate() {
            let encoding = p.0.encoding().unwrap();
            encoding.accepted(receipt.value);
            if trace_active {
                cuts.accepted(window_trace, receipt.value, index);
                window_trace.accepted(receipt.value, index, &encoding.window_writes);
            }
        }
        self.ctx
            .work
            .programs
            .fetch_add(programs as u64, Ordering::Relaxed);
        Ok(receipt)
    }
}
