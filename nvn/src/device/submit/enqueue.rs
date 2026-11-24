//! Whole-submission acceptance, tail signals and fault retirement.
use super::waits::queue;
use super::*;

impl Device {
    pub(in crate::device) fn enqueue(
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
            host_points: None,
        })
    }
}
