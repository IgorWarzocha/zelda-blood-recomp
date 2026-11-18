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
            // EXT_descriptor_heap reservations remain bound until reset, even
            // after execution completes. Unbind them before a heap can recycle.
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
            // Capture each raw result once before recycling its Vulkan pool.
            // Exported completion actions retain the cache, not a reused slot.
            for query in &self.submissions.slots.front().unwrap().queries {
                match query.recycle()? {
                    Some(super::super::counter::query::Pools::Segment(pools)) => {
                        self.submissions.free_queries.push(pools)
                    }
                    Some(super::super::counter::query::Pools::Timestamp(pool)) => {
                        self.submissions.free_timestamps.push(pool)
                    }
                    None => {}
                }
            }
            let slot = self.submissions.slots.pop_front().unwrap();
            for image in slot.images {
                // A later accepted body can already own this image's latest use.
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
        crate::gpu::buffer::address_ledger::completed(
            self.lifetime.owner,
            self.submissions.completed,
        );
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
        // Caller has proven device idle. Reset recording and executable bodies
        // before dropping cached heaps or their implementation-reserved ranges.
        unsafe {
            self.logical
                .device
                .reset_command_pool(self.command_pool, vk::CommandPoolResetFlags::empty())
        }
        .map_err(|result| {
            eprintln!("vk idle command-pool reset failed: {result:?}; resources retained");
            Error::Submit
        })?;
        for queries in &mut self.submissions.free_queries {
            queries.destroy(&self.logical.device);
        }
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
        for pool in self.submissions.free_timestamps.drain(..) {
            unsafe { self.logical.device.destroy_query_pool(pool, None) };
        }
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
        // No resource destructor may recycle a heap while a failed command
        // reset/idle leaves its reservation or physical execution outstanding.
        std::mem::forget(std::mem::take(&mut self.buffers));
        std::mem::forget(std::mem::take(&mut self.cached_copy_sources));
        std::mem::forget(std::mem::take(&mut self.buffer_publications));
        std::mem::forget(std::mem::take(&mut self.submissions));
        std::mem::forget(std::mem::take(&mut self.graphics));
        std::mem::forget(std::mem::take(&mut self.programs));
        std::mem::forget(self.scene.take());
        std::mem::forget(self.lifetime.clone());
    }
}
