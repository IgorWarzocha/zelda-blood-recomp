//! Physical completion retires command ownership before resource ownership.
use super::*;

impl GameRenderer {
    pub(in crate::gpu::game::submission) fn retire_submissions(
        &mut self,
        value: u64,
    ) -> Result<(), Error> {
        while self
            .submissions
            .slots
            .front()
            .is_some_and(|slot| slot.value <= value)
        {
            let command = self.submissions.slots.front().unwrap().command;
            if let Err(result) = unsafe {
                self.logical
                    .device
                    .reset_command_buffer(command, vk::CommandBufferResetFlags::empty())
            } {
                self.lifetime.faulted.store(true, Ordering::Release);
                eprintln!(
                    "vk completed command reset failed command={command:?} result={result:?}; command and deferred resources retained"
                );
                return Err(Error::Submit);
            }
            let slot = self.submissions.slots.pop_front().unwrap();
            for image in slot.images {
                if self
                    .submissions
                    .image_uses
                    .get(&image)
                    .is_some_and(|token| token.value() <= slot.value)
                {
                    self.submissions.image_uses.remove(&image);
                }
            }
            self.submissions.free_commands.push(slot.command);
        }
        self.submissions.completed = value.min(self.submissions.accepted);
        while self
            .submissions
            .releases
            .front()
            .is_some_and(|(value, _)| *value <= self.submissions.completed)
        {
            let (_, release) = self.submissions.releases.pop_front().unwrap();
            release(&self.logical.device);
        }
        Ok(())
    }

    pub(in crate::gpu::game) fn destroy_submissions(&mut self) -> Result<(), Error> {
        unsafe {
            self.logical
                .device
                .reset_command_pool(self.command_pool, vk::CommandPoolResetFlags::empty())
        }
        .map_err(|result| {
            eprintln!("vk idle command-pool reset failed: {result:?}; resources retained");
            Error::Submit
        })?;
        let batches = self
            .submissions
            .recording
            .take()
            .into_iter()
            .chain(self.submissions.sealed.drain(..).map(|sealed| sealed.batch));
        for batch in batches {
            for page in batch.upload_pages {
                self.lifetime
                    .recycle_buffer(super::super::buffer_pool::Kind::Upload, page.buffer);
            }
            for release in batch.releases {
                release(&self.logical.device);
            }
        }
        self.submissions.slots.clear();
        for (_, release) in self.submissions.releases.drain(..) {
            release(&self.logical.device);
        }
        if let Some(queries) = self.submissions.trace_queries.take() {
            queries.destroy(&self.logical.device);
        }
        Ok(())
    }

    pub(in crate::gpu::game) fn retain_failed_teardown(&mut self) {
        self.lifetime.faulted.store(true, Ordering::Release);
        std::mem::forget(std::mem::take(&mut self.submissions));
        std::mem::forget(std::mem::take(&mut self.graphics));
        std::mem::forget(self.lifetime.clone());
    }
}
