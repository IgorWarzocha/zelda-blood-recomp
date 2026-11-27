//! A cached heap owns only immutable descriptors; command uses own its lifetime.
use super::{Bound, WeakBound};
use crate::{
    Error,
    gpu::{
        buffer::Buffer,
        game::{buffer_pool::Kind, submission::DeviceLifetime},
    },
};
use std::sync::Arc;

pub(super) struct Storage {
    buffer: Option<Buffer>,
    lifetime: Arc<DeviceLifetime>,
    data: Option<Vec<u8>>,
    details: Option<String>,
    pub(super) bytes: u64,
}

impl Storage {
    pub(super) fn new(
        buffer: Buffer,
        lifetime: Arc<DeviceLifetime>,
        data: Option<Vec<u8>>,
        details: Option<String>,
    ) -> Arc<Self> {
        let bytes = buffer.allocation_size
            + size_of::<Self>() as u64
            + data.as_ref().map_or(0, |v| v.capacity() as u64)
            + details.as_ref().map_or(0, |v| v.capacity() as u64);
        Arc::new(Self {
            buffer: Some(buffer),
            lifetime,
            data,
            details,
            bytes,
        })
    }
}

impl Drop for Storage {
    fn drop(&mut self) {
        if let Some(buffer) = self.buffer.take() {
            // Each recording retains an Arc through actual completion. Cache
            // eviction alone cannot recycle an in-flight descriptor allocation.
            self.lifetime.recycle_buffer(Kind::DescriptorHeap, buffer);
        }
    }
}

impl Bound {
    pub(in crate::gpu::game::graphics) fn downgrade(&self) -> WeakBound {
        WeakBound {
            storage: Arc::downgrade(&self.storage),
            resource: self.resource,
            sampler: self.sampler,
            roots: self.roots,
            push_base: self.push_base,
            root_count: self.root_count,
        }
    }

    pub(super) fn capture(
        &self,
        id: u64,
        capture: Option<&crate::gpu::pipeline_capture::Capture>,
    ) -> Result<(), Error> {
        if let Some(capture) = capture.filter(|capture| capture.first(id, "heap")) {
            let data = self.storage.data.as_ref().ok_or(Error::Phase)?;
            let details = self.storage.details.as_ref().ok_or(Error::Phase)?;
            capture.write(&format!("pipeline-{id}-draw-heap.bin"), data)?;
            capture.write(&format!("pipeline-{id}-draw-heap.txt"), details.as_bytes())?;
        }
        Ok(())
    }
}

impl WeakBound {
    pub(in crate::gpu::game::graphics) fn upgrade(&self) -> Option<Bound> {
        Some(Bound {
            storage: self.storage.upgrade()?,
            resource: self.resource,
            sampler: self.sampler,
            roots: self.roots,
            push_base: self.push_base,
            root_count: self.root_count,
        })
    }
}
