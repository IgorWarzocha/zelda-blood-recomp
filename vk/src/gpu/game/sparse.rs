//! Demand-committed private pool buffers; bind completion is a GPU dependency.
use super::*;
use std::{collections::VecDeque, sync::atomic::Ordering};

pub(super) struct Queue {
    timeline: Timeline,
    accepted: u64,
    retired: VecDeque<(u64, Buffer)>,
}

impl Queue {
    fn create(device: &ash::Device) -> Result<Self, Error> {
        Ok(Self {
            timeline: Timeline::create(device)?,
            accepted: 0,
            retired: VecDeque::new(),
        })
    }

    fn bind(
        &mut self,
        device: &ash::Device,
        queue: vk::Queue,
        buffer: vk::Buffer,
        binds: &[vk::SparseMemoryBind],
    ) -> Result<u64, Error> {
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

    fn poll(&mut self, device: &ash::Device) -> Result<(), Error> {
        if self.retired.is_empty() {
            return Ok(());
        }
        let completed = self.timeline.completed(device)?;
        // Buffers may reach their main-queue completion out of bind order.
        let mut pending = VecDeque::new();
        while let Some((value, buffer)) = self.retired.pop_front() {
            if value <= completed {
                buffer.destroy(device)
            } else {
                pending.push_back((value, buffer))
            }
        }
        self.retired = pending;
        Ok(())
    }

    pub(super) fn destroy(self, device: &ash::Device) {
        for (_, buffer) in self.retired {
            buffer.destroy(device)
        }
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
        let result = state
            .as_mut()
            .map_or(Ok(()), |state| state.poll(&self.logical.device));
        if result.is_err() {
            self.faulted.store(true, Ordering::Release)
        }
        result
    }

    pub(super) fn retire_sparse(&self, buffer: Buffer) {
        let bind = buffer.sparse.as_ref().map_or(0, |pages| pages.last_bind);
        let mut state = self.sparse.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(state) = state.as_mut() {
            state.retired.push_back((bind, buffer));
            if let Err(error) = self
                .check_device_faults()
                .and_then(|_| state.poll(&self.logical.device))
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
        let buffer = Buffer::sparse(
            &self.logical.device,
            size,
            self.native_buffer_usage(),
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
                &self.logical.device,
                &self.adapter.memory,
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
                *state = Some(Queue::create(&self.logical.device)?)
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
