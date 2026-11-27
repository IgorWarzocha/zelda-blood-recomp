//! Demand-committed private pool buffers; bind completion is a GPU dependency.
use super::*;
use std::{collections::VecDeque, sync::atomic::Ordering};

pub(super) struct Queue {
    timeline: Timeline,
    accepted: u64,
    retired: VecDeque<(u64, Buffer)>,
    bind_queue: vk::Queue,
    spares: super::sparse_spare::Spares,
}

impl Queue {
    fn create(
        device: &ash::Device,
        limits: &vk::PhysicalDeviceLimits,
        statistics: std::sync::Arc<super::super::buffer::sparse::Statistics>,
    ) -> Result<Self, Error> {
        Ok(Self {
            timeline: Timeline::create(device)?,
            accepted: 0,
            retired: VecDeque::new(),
            bind_queue: vk::Queue::null(),
            spares: super::sparse_spare::Spares::new(limits, statistics),
        })
    }

    fn bind(
        &mut self,
        device: &ash::Device,
        queue: vk::Queue,
        buffer: vk::Buffer,
        binds: &[vk::SparseMemoryBind],
    ) -> Result<u64, Error> {
        self.bind_queue = queue;
        let value = self.timeline.value(0);
        let signal_semaphores = [self.timeline.semaphore];
        let signal_values = [value];
        let wait_semaphores: Vec<_> = (self.accepted != 0)
            .then_some(self.timeline.semaphore)
            .into_iter()
            .collect();
        let wait_values: Vec<_> = (self.accepted != 0)
            .then_some(self.accepted)
            .into_iter()
            .collect();
        let mut timeline = vk::TimelineSemaphoreSubmitInfo::default()
            .wait_semaphore_values(&wait_values)
            .signal_semaphore_values(&signal_values);
        let buffers = [vk::SparseBufferMemoryBindInfo::default()
            .buffer(buffer)
            .binds(binds)];
        let info = vk::BindSparseInfo::default()
            .buffer_binds(&buffers)
            .wait_semaphores(&wait_semaphores)
            .signal_semaphores(&signal_semaphores)
            .push_next(&mut timeline);
        unsafe { device.queue_bind_sparse(queue, &[info], vk::Fence::null()) }.map_err(
            |result| {
                eprintln!("vk sparse bind: {result:?}");
                if result == vk::Result::ERROR_DEVICE_LOST {
                    Error::DeviceLost
                } else {
                    Error::Submit
                }
            },
        )?;
        self.accepted = value;
        Ok(value)
    }

    fn bind_groups(
        &mut self,
        device: &ash::Device,
        queue: vk::Queue,
        buffers: &[vk::Buffer],
        binds: &[&[vk::SparseMemoryBind]],
    ) -> Result<u64, Error> {
        self.bind_queue = queue;
        let value = self.timeline.value(0);
        let signal_semaphores = [self.timeline.semaphore];
        let signal_values = [value];
        let wait_semaphores: Vec<_> = (self.accepted != 0)
            .then_some(self.timeline.semaphore)
            .into_iter()
            .collect();
        let wait_values: Vec<_> = (self.accepted != 0)
            .then_some(self.accepted)
            .into_iter()
            .collect();
        let infos: Vec<_> = buffers
            .iter()
            .zip(binds)
            .map(|(buffer, binds)| {
                vk::SparseBufferMemoryBindInfo::default()
                    .buffer(*buffer)
                    .binds(binds)
            })
            .collect();
        let mut timeline = vk::TimelineSemaphoreSubmitInfo::default()
            .wait_semaphore_values(&wait_values)
            .signal_semaphore_values(&signal_values);
        let info = vk::BindSparseInfo::default()
            .buffer_binds(&infos)
            .wait_semaphores(&wait_semaphores)
            .signal_semaphores(&signal_semaphores)
            .push_next(&mut timeline);
        unsafe { device.queue_bind_sparse(queue, &[info], vk::Fence::null()) }.map_err(
            |result| {
                eprintln!("vk sparse unbind: {result:?}");
                if result == vk::Result::ERROR_DEVICE_LOST {
                    Error::DeviceLost
                } else {
                    Error::Submit
                }
            },
        )?;
        self.accepted = value;
        Ok(value)
    }

    fn poll(
        &mut self,
        device: &ash::Device,
        queue_access: &std::sync::Mutex<()>,
    ) -> Result<(), Error> {
        if self.retired.is_empty() && !self.spares.needs_reap() {
            return Ok(());
        }
        let completed = self.timeline.completed(device)?;
        self.spares.reap(device, completed);
        // Buffers may reach their main-queue completion out of bind order.
        let mut pending = VecDeque::new();
        let mut ready = Vec::new();
        while let Some((value, buffer)) = self.retired.pop_front() {
            if value <= completed {
                ready.push(buffer);
            } else {
                pending.push_back((value, buffer));
            }
        }
        self.retired = pending;
        if ready.is_empty() {
            return Ok(());
        }
        self.publish(device, queue_access, ready, completed)
    }

    fn publish(
        &mut self,
        device: &ash::Device,
        queue_access: &std::sync::Mutex<()>,
        ready: Vec<Buffer>,
        completed: u64,
    ) -> Result<(), Error> {
        if !self.spares.enabled() {
            let count = ready.len() as u64;
            for buffer in ready {
                buffer.destroy(device);
            }
            self.spares.note_destroyed(count);
            return Ok(());
        }
        let mut released = Vec::with_capacity(ready.len());
        for buffer in ready {
            released.push(buffer.into_sparse_va());
        }
        let buffers: Vec<_> = released
            .iter()
            .filter(|(_, binds, _, _, _)| !binds.is_empty())
            .map(|(kept, _, _, _, _)| kept.buffer)
            .collect();
        let bind_refs: Vec<&[vk::SparseMemoryBind]> = released
            .iter()
            .filter(|(_, binds, _, _, _)| !binds.is_empty())
            .map(|(_, binds, _, _, _)| binds.as_slice())
            .collect();
        let value = if buffers.is_empty() {
            Ok(self.accepted)
        } else if self.bind_queue == vk::Queue::null() {
            Err(Error::Phase)
        } else {
            queue_access
                .lock()
                .map_err(|_| Error::Device)
                .and_then(|_queue| self.bind_groups(device, self.bind_queue, &buffers, &bind_refs))
        };
        let value = match value {
            Ok(value) => value,
            Err(error) => {
                let count = released.len() as u64;
                for (kept, _, memories, mut charge, bytes) in released {
                    kept.statistics
                        .physical
                        .fetch_sub(bytes, std::sync::atomic::Ordering::Relaxed);
                    charge.release();
                    kept.destroy(device, memories);
                }
                self.spares.note_destroyed(count);
                return Err(error);
            }
        };
        let mut kepts = Vec::with_capacity(released.len());
        for (mut kept, _, memories, charge, bytes) in released {
            kept.unbind = kept.unbind.max(value);
            self.spares.hold_free(value, memories, charge, bytes);
            kepts.push(kept);
        }
        self.spares.retain(device, kepts, completed);
        Ok(())
    }

    pub(super) fn destroy(mut self, device: &ash::Device) {
        for (_, buffer) in self.retired {
            buffer.destroy(device)
        }
        self.spares.destroy_all(device);
        self.timeline.destroy(device);
    }
}

impl submission::DeviceLifetime {
    pub(super) fn sparse_wait(&self) -> Result<Option<(vk::Semaphore, u64)>, Error> {
        let state = self.sparse.lock().map_err(|_| Error::Device)?;
        Ok(state
            .as_ref()
            .filter(|q| q.accepted != 0)
            .map(|q| (q.timeline.semaphore, q.accepted)))
    }

    pub(super) fn poll_sparse_retirement(&self) -> Result<(), Error> {
        let mut state = self.sparse.lock().map_err(|_| Error::Device)?;
        let result = state.as_mut().map_or(Ok(()), |state| {
            state.poll(&self.logical.device, &self.logical.queue_access)
        });
        if result.is_err() {
            self.faulted.store(true, Ordering::Release)
        }
        result
    }

    pub(super) fn retire_sparse(&self, buffer: Buffer) {
        let bind = buffer
            .sparse
            .as_ref()
            .map_or(0, |pages| pages.last_bind.max(pages.retire_after));
        let mut state = self.sparse.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(state) = state.as_mut() {
            state.retired.push_back((bind, buffer));
            if let Err(error) = self
                .check_device_faults()
                .and_then(|_| state.poll(&self.logical.device, &self.logical.queue_access))
            {
                eprintln!("vk sparse retirement withheld: {error:?}");
                self.faulted.store(true, Ordering::Release);
            }
        } else {
            // No bind queue can mean only an untouched virtual allocation.
            buffer.destroy(&self.logical.device);
        }
    }
}

impl GameRenderer {
    pub fn sparse_buffer_supported(&self) -> bool {
        self.adapter.sparse_queue
            && self.logical.core_features.sparse_binding != 0
            && self.logical.core_features.sparse_residency_buffer != 0
            && self.logical.buffer_device_address
    }

    pub fn create_sparse_buffer(&mut self, id: u64, size: u64) -> Result<(), Error> {
        if self.is_faulted() {
            return Err(Error::Device);
        }
        if !self.sparse_buffer_supported() {
            return Err(Error::Unsupported);
        }
        if size == 0 || self.buffer_id_live(id) {
            return Err(Error::Memory);
        }
        let usage = self.native_buffer_usage();
        if let Some(kept) = self
            .lifetime
            .sparse
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .as_mut()
            .and_then(|queue| queue.spares.take(size, usage))
        {
            let buffer = Buffer::adopt_sparse(&self.logical.device, kept);
            self.buffers.insert(id, buffer);
            return Ok(());
        }
        let buffer = Buffer::sparse(
            &self.logical.device,
            size,
            usage,
            self.lifetime.sparse_statistics.clone(),
        )?;
        self.buffers.insert(id, buffer);
        static REPORTED: std::sync::Once = std::sync::Once::new();
        REPORTED.call_once(|| eprintln!("vk: native sparse pool experiment enabled; full stable BDA virtual ranges, physical chunks admitted before use; GPU timeline binding dependency, no implicit zero pages"));
        Ok(())
    }

    pub fn ensure_buffer_resident(&mut self, id: u64, offset: u64, size: u64) -> Result<(), Error> {
        if self.is_faulted() {
            return Err(Error::Device);
        }
        let result = (|| {
            let buffer = self.buffers.get_mut(&id).ok_or(Error::Missing)?;
            if offset.checked_add(size).is_none_or(|end| end > buffer.size) {
                return Err(Error::Memory);
            }
            let Some(pages) = buffer.sparse.as_mut() else {
                return Ok(());
            };
            if pages.covers(offset, size) {
                return Ok(());
            }
            let prepared = pages.prepare(
                &self.logical.allocator,
                offset,
                size,
                self.logical.max_readback_size,
            );
            buffer.allocation_size = pages.physical_bytes();
            buffer
                .accounting
                .resize(pages.physical_bytes(), pages.allocation_count());
            let binds = prepared?;
            if binds.is_empty() {
                return Ok(());
            }
            let mut state = self.lifetime.sparse.lock().map_err(|_| Error::Device)?;
            if state.is_none() {
                *state = Some(Queue::create(
                    &self.logical.device,
                    &self.adapter.limits,
                    self.lifetime.sparse_statistics.clone(),
                )?)
            }
            let queue_access = self
                .logical
                .queue_access
                .lock()
                .map_err(|_| Error::Device)?;
            pages.last_bind = state.as_mut().ok_or(Error::Phase)?.bind(
                &self.logical.device,
                self.queue,
                buffer.buffer,
                &binds,
            )?;
            drop(queue_access);
            let number = self
                .lifetime
                .sparse_statistics
                .binds
                .fetch_add(1, Ordering::Relaxed)
                + 1;
            drop(state);
            super::super::buffer::address_ledger::refresh(buffer, Some(id), "sparse-bind-accepted");
            if number.is_power_of_two() {
                let statistics = &self.lifetime.sparse_statistics;
                let dense_active: u64 = self
                    .buffers
                    .values()
                    .filter(|b| !b.is_sparse())
                    .map(|b| b.allocation_size)
                    .sum();
                eprintln!(
                    "vk sparse pool: binds={number} buffers={} logical_va_bytes={} committed_physical_bytes={} active_non_sparse_buffer_bytes={dense_active}; sparse counts include deferred retirement, active dense excludes staging/pool/driver allocations",
                    statistics.buffers.load(Ordering::Relaxed),
                    statistics.logical.load(Ordering::Relaxed),
                    statistics.physical.load(Ordering::Relaxed)
                );
            }
            Ok(())
        })();
        if result.is_err() {
            self.lifetime.faulted.store(true, Ordering::Release);
            eprintln!(
                "vk sparse admission failed buffer={id} offset={offset:#x} size={size:#x}; consumer not admitted"
            );
        }
        result
    }
}
