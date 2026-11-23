//! Accept retained programs and their deferred query reductions in queue order.
use super::*;
mod waits;
use waits::Waits;

/// Keep earlier independent graphics groups before the first relevant wait.
/// One driver call and one graphics completion still cover the full prefix.
pub(super) fn queue(
    ctx: &Context,
    buffers: &[vk::CommandBufferSubmitInfo<'_>],
    waits: &[(usize, vk::SemaphoreSubmitInfo<'_>)],
    epoch_before_first_wait: bool,
    epoch: bool,
    signals: &[vk::SemaphoreSubmitInfo<'_>],
    value: u64,
) -> Result<(), vk::Result> {
    let offset = |index| index + usize::from(epoch && (index != 0 || epoch_before_first_wait));
    if waits.is_empty() || waits.len() == 1 && offset(waits[0].0) == 0 {
        let wait = waits.first().map(|(_, wait)| wait);
        let batch = [vk::SubmitInfo2::default()
            .command_buffer_infos(buffers)
            .wait_semaphore_infos(wait.map(std::slice::from_ref).unwrap_or_default())
            .signal_semaphore_infos(signals)];
        return unsafe { ctx.renderer.submit(&batch, vk::Fence::null(), value) };
    }
    let mut batches = Vec::with_capacity(waits.len() + 1);
    let mut infos = Vec::with_capacity(waits.len());
    infos.extend(waits.iter().map(|(_, info)| *info));
    let start = offset(waits[0].0);
    if start != 0 {
        batches.push(vk::SubmitInfo2::default().command_buffer_infos(&buffers[..start]));
    }
    let mut i = 0;
    while i < waits.len() {
        let start = waits[i].0;
        let end = i + waits[i..].partition_point(|(index, _)| *index == start);
        let next = waits.get(end).map(|(index, _)| offset(*index));
        let commands = &buffers[offset(start)..next.unwrap_or(buffers.len())];
        let mut batch = vk::SubmitInfo2::default()
            .command_buffer_infos(commands)
            .wait_semaphore_infos(&infos[i..end]);
        if next.is_none() {
            batch = batch.signal_semaphore_infos(signals);
        }
        batches.push(batch);
        i = end;
    }
    unsafe { ctx.renderer.submit(&batches, vk::Fence::null(), value) }
}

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
        self.submit_after_releasing(lists, producer, &[], &[])
    }

    /// Exact current raw destinations selected by an original CPU observer.
    /// The caller publishes visibility only after this submission is accepted.
    pub(crate) fn submit_after_releasing(
        &mut self,
        lists: &[Program],
        producer: Option<&Submission>,
        interior: &[(usize, Submission)],
        raw: &[crate::PhysicalSlice],
    ) -> Result<Submission, Error> {
        if lists.is_empty() {
            return Err(Error::Invalid("empty submission"));
        }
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
        waits.remap(|index| cuts.before(index));
        let ordered = cuts.interleave(lists);
        let samples = self.samples.prepare(
            self,
            ordered.iter().chain(host_visibility.iter()),
            waits.positions(),
        )?;
        let probe = if self.probe.generation.is_some() {
            self.probe.begin(
                &self.ctx,
                &samples.programs,
                self.submitted.saturating_add(1),
            )?
        } else {
            None
        };
        let probe_prefix = |index| if probe.is_some() { index } else { 0 };
        let mut buffers = Vec::with_capacity(samples.programs.len());
        let mut seed_groups = Vec::new();
        {
            let mut position = waits.positions();
            for (index, program) in samples.programs.iter().enumerate() {
                let before = buffers.len() + probe_prefix(index);
                position(index, before);
                let encoding = program.0.encoding()?;
                if !encoding.seed_images.is_empty() {
                    seed_groups.push((before, encoding.seed_images.as_slice()));
                }
                buffers.extend(
                    encoding.commands().map(|command| {
                        vk::CommandBufferSubmitInfo::default().command_buffer(command)
                    }),
                );
            }
            let end = samples.programs.len();
            position(end, buffers.len() + probe_prefix(end));
        }
        let program_commands = buffers.len();
        if let Some(sample) = &probe {
            sample.interleave(&mut buffers);
        }
        let probe_commands = buffers.len() - program_commands;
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
        let mut receipt = match self.enqueue_seed_consumer(
            buffers,
            seed_acquire,
            waits,
            shaders,
            timestamps,
            diagnostics,
        ) {
            Ok(receipt) => receipt,
            Err(error) => {
                self.probe.discard_lineage();
                if matches!(error, Error::Vulkan(vk::Result::ERROR_DEVICE_LOST)) {
                    self.pending
                        .extend(samples.programs.into_iter().map(|p| (u64::MAX, p)));
                    if let Some(sample) = probe {
                        self.probe.retain(u64::MAX, sample);
                    }
                }
                return Err(error);
            }
        };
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
                "batch={} original_programs={} issued_programs={programs} program_commands={program_commands} generated_commands={} probe_commands={probe_commands}",
                receipt.value,
                lists.len(),
                exclusive.len(),
            ),
        );
        if let Some(sample) = probe {
            self.probe.retain(receipt.value, sample);
        }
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
    pub(super) fn enqueue(
        &mut self,
        buffers: Cow<'_, [vk::CommandBufferSubmitInfo<'_>]>,
        waits: &[(usize, vk::SemaphoreSubmitInfo<'_>)],
        shaders: bool,
        timestamps: bool,
        diagnostics: Vec<crate::predicate::diagnostic::Item>,
    ) -> Result<Submission, Error> {
        let uploads = self.mapped_uploads.encode(self)?;
        let Some(program) = uploads else {
            return self.enqueue_buffers(buffers, waits, shaders, timestamps, diagnostics);
        };
        let commands = program.0.encoding()?.commands();
        let mut prefix: Vec<_> = commands
            .map(|command| vk::CommandBufferSubmitInfo::default().command_buffer(command))
            .collect();
        let count = prefix.len();
        let alongside_body = !buffers.is_empty();
        prefix.extend_from_slice(&buffers);
        let waits = waits
            .iter()
            .map(|&(at, wait)| (at + count, wait))
            .collect::<Vec<_>>();
        match self.enqueue_buffers(Cow::Owned(prefix), &waits, shaders, timestamps, diagnostics) {
            Ok(receipt) => {
                self.mapped_uploads
                    .accepted(receipt.value, count, alongside_body);
                self.pending.push_back((receipt.value, program));
                Ok(receipt)
            }
            Err(error) => {
                if matches!(error, Error::Vulkan(vk::Result::ERROR_DEVICE_LOST)) {
                    self.pending.push_back((u64::MAX, program));
                }
                Err(error)
            }
        }
    }

    fn enqueue_buffers(
        &mut self,
        mut buffers: Cow<'_, [vk::CommandBufferSubmitInfo<'_>]>,
        waits: &[(usize, vk::SemaphoreSubmitInfo<'_>)],
        shaders: bool,
        timestamps: bool,
        diagnostics: Vec<crate::predicate::diagnostic::Item>,
    ) -> Result<Submission, Error> {
        let value = self
            .submitted
            .checked_add(1)
            .ok_or(Error::Invalid("timeline exhausted"))?;
        self.timeline.check_alive()?;
        self.faults.status()?;
        if !self.pending.is_empty() && value.is_multiple_of(16) {
            self.retire()?;
        }
        let snapshot = if shaders || !diagnostics.is_empty() {
            let slot = self
                .faults
                .prepare(&self.preparation.0.fault, diagnostics)?;
            if let Some(command) = slot.diagnostic_command() {
                buffers
                    .to_mut()
                    .push(vk::CommandBufferSubmitInfo::default().command_buffer(command));
            }
            buffers
                .to_mut()
                .push(vk::CommandBufferSubmitInfo::default().command_buffer(slot.command()));
            Some(slot)
        } else {
            None
        };
        let epoch = if timestamps {
            let clock = self.timestamps.as_mut().expect("installed timestamp clock");
            let slot = self.timeline.track(clock.prepare())?;
            buffers.to_mut().insert(
                0,
                vk::CommandBufferSubmitInfo::default().command_buffer(slot.command),
            );
            Some(slot)
        } else {
            None
        };
        let signals = [vk::SemaphoreSubmitInfo::default()
            .semaphore(self.timeline.semaphore)
            .value(value)
            .stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)];
        let deferred = self.deferred_graphics_wait;
        let own_wait = waits
            .first()
            .filter(|(at, wait)| *at == 0 && wait.semaphore == self.timeline.semaphore);
        let single;
        let mut merged = Cow::Borrowed(waits);
        if let Some(producer) = deferred {
            if let Some((_, existing)) = own_wait {
                if producer > existing.value {
                    merged.to_mut()[0].1.value = producer;
                }
            } else {
                single = [(0, self.graphics_wait_info(producer))];
                if waits.is_empty() {
                    merged = Cow::Borrowed(&single);
                } else {
                    let mut with_wait = Vec::with_capacity(waits.len() + 1);
                    with_wait.extend(single);
                    with_wait.extend_from_slice(waits);
                    merged = Cow::Owned(with_wait);
                }
            }
        }
        let submitted = queue(
            &self.ctx,
            &buffers,
            &merged,
            own_wait.is_none() && deferred.is_none(),
            epoch.is_some(),
            &signals,
            value,
        );
        if let Err(error) = submitted {
            if let Some(slot) = epoch {
                self.timestamps
                    .as_mut()
                    .unwrap()
                    .cancel(slot, error == vk::Result::ERROR_DEVICE_LOST);
            }
            if let Some(snapshot) = snapshot {
                self.faults
                    .cancel(snapshot, error == vk::Result::ERROR_DEVICE_LOST);
            }
            return self.timeline.track(Err(error.into()));
        }
        self.deferred_graphics_wait = None;
        if let Some(producer) = deferred {
            platform::frame_trace::event(
                "nvn_wait_carried",
                format_args!(
                    "producer={producer} batch={value} command_buffers={}",
                    buffers.len()
                ),
            );
        }
        self.submitted = value;
        self.host_raw_cut = None;
        self.ctx.work.submitted.store(value, Ordering::Relaxed);
        if let Some(slot) = epoch {
            self.timestamps.as_mut().unwrap().accept(value, slot);
        }
        if let Some(snapshot) = snapshot {
            self.faults.accept(value, snapshot);
        }
        Ok(Submission {
            timeline: self.timeline.clone(),
            value,
            verdict: self.faults.last.clone(),
            released_timestamps: None,
        })
    }
}
