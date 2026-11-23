//! Accept retained programs and their deferred query reductions in queue order.
use super::*;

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
        self.submit_after_releasing(lists, producer, &[])
    }

    /// Exact current raw destinations selected by an original CPU observer.
    /// The caller publishes visibility only after this submission is accepted.
    pub(crate) fn submit_after_releasing(
        &mut self,
        lists: &[Program],
        producer: Option<&Submission>,
        raw: &[crate::PhysicalSlice],
    ) -> Result<Submission, Error> {
        if lists.is_empty() {
            return Err(Error::Invalid("empty submission"));
        }
        let wait = producer
            .map(|receipt| self.queue_wait_info(receipt))
            .transpose()?;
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
        let mut timestamp_spans = self.host_timestamps.destinations(lists);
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
            timestamp_spans.push(slice.span.clone());
        }
        let host_visibility = if timestamp_spans.is_empty() {
            None
        } else {
            Some(self.compile(move |recorder| {
                recorder
                    .ops
                    .push(crate::commands::Op::HostRaw(timestamp_spans));
                Ok(())
            })?)
        };
        let mut cuts = self.window_trace.prepare_cuts(self, lists);
        let ordered = cuts.interleave(lists);
        let samples = self.samples.prepare(
            self,
            init.iter()
                .chain(ordered.iter())
                .chain(host_visibility.iter()),
        )?;
        let mut buffers = Vec::with_capacity(samples.programs.len());
        let mut seed_groups = Vec::new();
        for (index, program) in samples.programs.iter().enumerate() {
            let encoding = program.0.encoding()?;
            if !encoding.seed_images.is_empty() {
                seed_groups.push((index, buffers.len(), encoding.seed_images.as_slice()));
            }
            buffers.extend(
                encoding
                    .commands()
                    .map(|command| vk::CommandBufferSubmitInfo::default().command_buffer(command)),
            );
        }
        let program_commands = buffers.len();
        let probe = if self.probe.generation.is_some() {
            self.probe.begin(
                &self.ctx,
                &samples.programs,
                self.submitted.saturating_add(1),
            )?
        } else {
            None
        };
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
        let seed_acquire =
            self.seed_acquires(seed_groups.into_iter().map(|(index, offset, images)| {
                (offset + if probe.is_some() { index } else { 0 }, images)
            }))?;
        let mut receipt = match self.enqueue_seed_consumer(
            buffers,
            seed_acquire,
            wait,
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
        if let Some(producer) = producer {
            platform::frame_trace::event(
                "nvn_wait_with_body",
                format_args!("producer={} batch={}", producer.value(), receipt.value()),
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
