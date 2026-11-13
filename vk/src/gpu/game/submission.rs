//! Queue submission and hardware completion are deliberately separate states.
use super::super::{fence::Timeline, instance::Loaded, logical::Logical};
use super::GameRenderer;
use crate::Error;
use ash::vk;
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, atomic::AtomicBool};

pub(super) struct DeviceLifetime {
    pub loaded: Arc<Loaded>,
    pub logical: Arc<Logical>,
    pub timeline: Arc<Timeline>,
    surface: Mutex<Option<vk::SurfaceKHR>>,
    pub faulted: AtomicBool,
    accepted: AtomicU64,
    pub owner: u64,
    pub idle_proven: AtomicBool,
    pub(super) buffer_pool: Mutex<super::buffer_pool::BufferPool>,
    pub(super) image_pool: Mutex<super::graphics::texture::pool::Pool>,
    pub(super) sparse: Mutex<Option<super::sparse::Queue>>,
    pub(super) sparse_statistics: Arc<super::super::buffer::sparse::Statistics>,
}
impl DeviceLifetime {
    pub(super) fn check_device_faults(&self) -> Result<(), Error> {
        if let Some(monitor) = &self.logical.device_fault {
            if let Err(error) = monitor.check(&self.logical.device) {
                self.faulted.store(true, Ordering::Release);
                return Err(error);
            }
        }
        if self.faulted.load(Ordering::Acquire) {
            Err(Error::Device)
        } else {
            Ok(())
        }
    }

    pub fn new(
        loaded: Arc<Loaded>,
        logical: Arc<Logical>,
        timeline: Arc<Timeline>,
        surface: vk::SurfaceKHR,
    ) -> Self {
        Self {
            loaded,
            logical,
            timeline,
            surface: Mutex::new(Some(surface)),
            faulted: AtomicBool::new(false),
            accepted: AtomicU64::new(0),
            owner: NEXT_OWNER.fetch_add(1, Ordering::Relaxed),
            idle_proven: AtomicBool::new(false),
            buffer_pool: Mutex::new(Default::default()),
            image_pool: Mutex::new(Default::default()),
            sparse: Mutex::new(None),
            sparse_statistics: Arc::new(Default::default()),
        }
    }
    pub fn destroy_surface(&self) {
        if let Some(surface) = self
            .surface
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .take()
            && surface != vk::SurfaceKHR::null()
        {
            self.loaded.destroy_surface(surface);
        }
    }

    /// Install `next` and return the previous non-null surface. The caller
    /// destroys that handle after the swapchain that used it is gone.
    pub(super) fn exchange_surface(&self, next: vk::SurfaceKHR) -> vk::SurfaceKHR {
        let mut slot = self.surface.lock().unwrap_or_else(|p| p.into_inner());
        let old = match slot.take() {
            Some(surface) if surface != vk::SurfaceKHR::null() => surface,
            _ => vk::SurfaceKHR::null(),
        };
        if next != vk::SurfaceKHR::null() {
            *slot = Some(next);
        }
        old
    }
}
impl Drop for DeviceLifetime {
    fn drop(&mut self) {
        if !self.idle_proven.load(Ordering::Acquire)
            && unsafe { self.logical.device.device_wait_idle() }.is_err()
        {
            return;
        }
        self.buffer_pool
            .get_mut()
            .unwrap_or_else(|p| p.into_inner())
            .destroy(&self.logical.device);
        self.image_pool
            .get_mut()
            .unwrap_or_else(|p| p.into_inner())
            .destroy(&self.logical.device);
        self.timeline.destroy(&self.logical.device);
        if let Some(sparse) = self
            .sparse
            .get_mut()
            .unwrap_or_else(|p| p.into_inner())
            .take()
        {
            sparse.destroy(&self.logical.device);
        }
        self.logical.destroy();
        self.destroy_surface();
        unsafe { self.loaded.instance().destroy_instance(None) };
    }
}

/// Hardware observation requires no renderer/replay/frontend mutex.
#[derive(Clone)]
pub struct CompletionWaiter {
    lifetime: Arc<DeviceLifetime>,
}
impl CompletionWaiter {
    pub fn poll(&self) -> Result<Option<Completed>, Error> {
        let owner = &self.lifetime;
        if owner.faulted.load(Ordering::Acquire) {
            return owner.check_device_faults().and(Err(Error::Device));
        }
        let value = owner
            .timeline
            .completed(&owner.logical.device)
            .map_err(|error| {
                let error = owner.check_device_faults().err().unwrap_or(error);
                owner.faulted.store(true, Ordering::Release);
                error
            })?;
        owner.check_device_faults()?;
        let value = value.min(owner.accepted.load(Ordering::Acquire));
        Ok((value != 0).then_some(Completed {
            owner: owner.owner,
            value,
        }))
    }
    pub fn wait(&self, submitted: Submitted) -> Result<Completed, Error> {
        let owner = &self.lifetime;
        if owner.faulted.load(Ordering::Acquire) {
            return Err(Error::Device);
        }
        if submitted.owner != owner.owner
            || submitted.value > owner.accepted.load(Ordering::Acquire)
        {
            return Err(Error::Phase);
        }
        owner
            .timeline
            .wait_value(&owner.logical.device, submitted.value)
            .map_err(|error| {
                let error = owner.check_device_faults().err().unwrap_or(error);
                owner.faulted.store(true, Ordering::Release);
                error
            })?;
        self.poll()?
            .filter(|done| done.covers(submitted))
            .ok_or(Error::Fence)
    }
}

static NEXT_OWNER: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[must_use = "queue acceptance is not physical completion"]
pub struct Submitted {
    owner: u64,
    value: u64,
}
impl Submitted {
    pub fn value(self) -> u64 {
        self.value
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Completed {
    owner: u64,
    value: u64,
}

impl Completed {
    pub fn covers(self, submitted: Submitted) -> bool {
        self.owner == submitted.owner && self.value >= submitted.value
    }
}

pub(super) type Release = Box<dyn FnOnce(&ash::Device) + Send>;
pub(super) struct Slot {
    pub value: u64,
    pub command: vk::CommandBuffer,
    pub queries: Vec<Arc<super::counter::query::Query>>,
}
pub(super) struct Submissions {
    accepted: u64,
    completed: u64,
    pub recording: Option<super::recording::RecordingBatch>,
    pub generation: u64,
    pub last_batch: Option<super::SubmittedBatch>,
    pub slots: VecDeque<Slot>,
    pub releases: VecDeque<(u64, Release)>,
    pub counter_scope: u64,
    pub buffer_uses: HashMap<u64, Submitted>,
    pub free_commands: Vec<vk::CommandBuffer>,
    pub free_queries: Vec<super::counter::Counters>,
    pub free_timestamps: Vec<vk::QueryPool>,
}
impl Default for Submissions {
    fn default() -> Self {
        Self {
            accepted: 0,
            completed: 0,
            recording: None,
            generation: 0,
            last_batch: None,
            slots: VecDeque::new(),
            releases: VecDeque::new(),
            counter_scope: 0,
            buffer_uses: HashMap::new(),
            free_commands: Vec::new(),
            free_queries: Vec::new(),
            free_timestamps: Vec::new(),
        }
    }
}

impl Submissions {
    pub(super) fn progress_values(&self) -> (u64, u64) {
        (self.accepted, self.completed)
    }
}

impl GameRenderer {
    pub fn completion_waiter(&self) -> CompletionWaiter {
        CompletionWaiter {
            lifetime: self.lifetime.clone(),
        }
    }

    pub(super) fn is_faulted(&self) -> bool {
        self.lifetime.faulted.load(Ordering::Acquire)
    }
    pub(super) fn note_buffer_uses(&mut self, buffers: impl IntoIterator<Item = u64>) {
        if let Some(batch) = self.submissions.recording.as_mut() {
            for id in buffers {
                if let Some(buffer) = self.buffers.get(&id) {
                    super::super::buffer::address_ledger::used(
                        buffer,
                        id,
                        self.lifetime.owner,
                        batch.generation,
                    );
                }
                batch.buffers.insert(id);
                if let Some(source) = self.buffer_publications.get(&id) {
                    if let Some(buffer) = self.buffers.get(&id) {
                        batch.publications.entry(id).or_insert_with(|| {
                            super::buffer_publication::PublicationUse {
                                buffer: buffer.buffer,
                                size: buffer.size,
                                source: source.clone(),
                            }
                        });
                    }
                }
            }
        }
    }
    pub fn recording_uses_buffer(&self, id: u64) -> bool {
        self.submissions
            .recording
            .as_ref()
            .is_some_and(|batch| batch.buffers.contains(&id))
    }
    pub(super) fn note_buffer_ranges(
        &mut self,
        ranges: impl IntoIterator<Item = (u64, u64, u64)>,
    ) -> Result<(), Error> {
        for (id, offset, size) in ranges {
            let buffer = self.buffers.get(&id).ok_or(Error::Missing)?;
            let remaining = buffer.size.checked_sub(offset).ok_or(Error::Memory)?;
            let size = if size == vk::WHOLE_SIZE {
                remaining
            } else {
                size
            };
            self.ensure_buffer_resident(id, offset, size)?;
            if let Some(source) = self.buffer_publications.get(&id) {
                source.touch(offset, size)?;
            }
            self.note_buffer_uses([id]);
        }
        Ok(())
    }
    pub(super) fn forget_buffer_use(&mut self, id: u64) {
        self.submissions.buffer_uses.remove(&id);
    }
    pub(super) fn buffer_in_flight(&self, id: u64) -> bool {
        self.submissions
            .recording
            .as_ref()
            .is_some_and(|batch| batch.buffers.contains(&id))
            || self
                .submissions
                .buffer_uses
                .get(&id)
                .is_some_and(|token| token.value > self.submissions.completed)
    }
    pub fn submitted(&self) -> Option<Submitted> {
        (self.submissions.accepted != 0).then_some(Submitted {
            owner: self.lifetime.owner,
            value: self.submissions.accepted,
        })
    }

    /// Nonblocking hardware observation, followed by safe resource reclamation.
    pub fn poll_completed(&mut self) -> Result<Option<Completed>, Error> {
        if self.is_faulted() {
            return Err(Error::Device);
        }
        let result = self
            .timeline
            .completed(&self.logical.device)
            .and_then(|value| {
                self.lifetime.check_device_faults()?;
                self.retire_submissions(value)
            })
            .map_err(|error| self.lifetime.check_device_faults().err().unwrap_or(error));
        if result.is_err() {
            self.lifetime
                .faulted
                .store(true, std::sync::atomic::Ordering::Release);
        }
        result?;
        self.lifetime.poll_sparse_retirement()?;
        Ok((self.submissions.completed != 0).then_some(Completed {
            owner: self.lifetime.owner,
            value: self.submissions.completed,
        }))
    }

    pub fn wait_submitted(&mut self, submitted: Submitted) -> Result<Completed, Error> {
        if self.is_faulted() {
            return Err(Error::Device);
        }
        if submitted.owner != self.lifetime.owner || submitted.value > self.submissions.accepted {
            return Err(Error::Phase);
        }
        if let Err(error) = self
            .timeline
            .wait_value(&self.logical.device, submitted.value)
        {
            self.lifetime
                .faulted
                .store(true, std::sync::atomic::Ordering::Release);
            return Err(error);
        }
        self.poll_completed()?
            .filter(|done| done.covers(submitted))
            .ok_or(Error::Fence)
    }

    pub(super) fn wait_last_submission(&mut self) -> Result<(), Error> {
        self.flush_recorded()?;
        if let Some(submitted) = self.submitted() {
            self.wait_submitted(submitted)?;
        }
        Ok(())
    }

    pub(super) fn defer_release(&mut self, release: impl FnOnce(&ash::Device) + Send + 'static) {
        // A failed submit/wait can leave resources referenced. Never reclaim
        // on an error path, even if the last successful prefix is complete.
        if let Some(batch) = self.submissions.recording.as_mut() {
            batch.releases.push(Box::new(release));
        } else if !self.is_faulted() && self.submissions.accepted <= self.submissions.completed {
            release(&self.logical.device);
        } else {
            self.submissions
                .releases
                .push_back((self.submissions.accepted, Box::new(release)));
        }
    }

    pub(super) fn defer_buffer_release(
        &mut self,
        id: u64,
        release: impl FnOnce(&ash::Device) + Send + 'static,
    ) -> Result<(), Error> {
        if self.is_faulted() || self.recording_uses_buffer(id) {
            self.defer_release(release);
            return Ok(());
        }
        let last = self.submissions.buffer_uses.get(&id).copied();
        if last.is_some_and(|last| last.value > self.submissions.completed) {
            // Reclaim an older finished resource without making unrelated
            // current recording work its new lifetime consumer. Never wait.
            if let Err(error) = self.poll_completed() {
                self.defer_release(release);
                return Err(error);
            }
        }
        if let Some(last) = last.filter(|last| last.value > self.submissions.completed) {
            let at = self
                .submissions
                .releases
                .iter()
                .position(|(value, _)| *value > last.value)
                .unwrap_or(self.submissions.releases.len());
            self.submissions
                .releases
                .insert(at, (last.value, Box::new(release)));
        } else {
            release(&self.logical.device);
        }
        Ok(())
    }

    pub(super) fn accept_submission(&mut self, value: u64) -> Submitted {
        self.submissions.accepted = value;
        self.lifetime.accepted.store(value, Ordering::Release);
        Submitted {
            owner: self.lifetime.owner,
            value,
        }
    }

    fn retire_submissions(&mut self, value: u64) -> Result<(), Error> {
        while self
            .submissions
            .slots
            .front()
            .is_some_and(|slot| slot.value <= value)
        {
            // Capture each raw result once before recycling its Vulkan pool.
            // Exported completion actions retain the cache, not a reused slot.
            for query in &self.submissions.slots.front().unwrap().queries {
                match query.recycle()? {
                    Some(super::counter::query::Pools::Segment(pools)) => {
                        self.submissions.free_queries.push(pools)
                    }
                    Some(super::counter::query::Pools::Timestamp(pool)) => {
                        self.submissions.free_timestamps.push(pool)
                    }
                    None => {}
                }
            }
            let slot = self.submissions.slots.pop_front().unwrap();
            self.submissions.free_commands.push(slot.command);
        }
        self.submissions.completed = value.min(self.submissions.accepted);
        super::super::buffer::address_ledger::completed(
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

    pub(super) fn destroy_submissions(&mut self) {
        for queries in &mut self.submissions.free_queries {
            queries.destroy(&self.logical.device);
        }
        if let Some(batch) = self.submissions.recording.take() {
            for page in batch.upload_pages {
                self.lifetime
                    .recycle_buffer(super::buffer_pool::Kind::Upload, page.buffer);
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
    }
}
