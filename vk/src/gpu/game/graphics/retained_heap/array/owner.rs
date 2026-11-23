//! The original scalar catalogue nominates one current table generation.
//! It retains descriptor bytes only. Current selected materials own targets.
use super::super::stats::Work;
use super::{GraphicsHeapArray, GraphicsHeapPlan, Publication, RetainedDevice};
use crate::Error;
use std::sync::{Arc, Mutex};

pub struct GraphicsHeapArrayOwner {
    count: u32,
    array: Mutex<Option<GraphicsHeapArray>>,
}

impl GraphicsHeapArrayOwner {
    pub fn new(count: u32) -> Self {
        Self {
            count,
            array: Mutex::new(None),
        }
    }

    pub fn lend(
        self: &Arc<Self>,
        device: &RetainedDevice,
        plan: &GraphicsHeapPlan,
    ) -> Result<Option<GraphicsHeapArray>, Error> {
        let Some(heap) = &plan.0.resident else {
            return Ok(None);
        };
        let mut current = self.array.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(array) = current.as_ref()
            && Arc::ptr_eq(heap, &array.0.heap)
        {
            super::super::stats::array_generation_lent();
            return Ok(Some(array.clone()));
        }
        let Some(mut array) = GraphicsHeapArray::new(device, heap.clone(), self.count, true)?
        else {
            return Ok(None);
        };
        array.1 = Arc::downgrade(self);
        *current = Some(array.clone());
        Ok(Some(array))
    }

    pub fn count(&self) -> u32 {
        self.count
    }

    pub fn metadata_bytes(&self) -> usize {
        std::mem::size_of::<Self>()
            + self
                .array
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .as_ref()
                .map_or(0, GraphicsHeapArray::metadata_bytes)
    }

    pub fn allocation_bytes(&self) -> u64 {
        self.array
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .as_ref()
            .map_or(0, GraphicsHeapArray::allocation_bytes)
    }
}

impl GraphicsHeapArray {
    pub(in crate::gpu::game::graphics::retained_heap) fn prepare(
        &self,
        device: &RetainedDevice,
        rows: &[(u32, &super::HeapDescriptor)],
        work: &mut Work,
        projected: &mut Option<Vec<(u32, u32)>>,
    ) -> Result<Option<Self>, Error> {
        match self.publish_selected(rows, work, projected)? {
            Publication::Ready => return Ok(Some(self.clone())),
            Publication::Full => return Ok(None),
            Publication::Conflict => {}
        }
        let Some(owner) = self.1.upgrade() else {
            return Ok(None);
        };
        let mut current = owner.array.lock().unwrap_or_else(|p| p.into_inner());
        // Another invocation may already have replaced the nominated generation.
        if let Some(array) = current.as_ref()
            && !Arc::ptr_eq(&array.0, &self.0)
            && Arc::ptr_eq(&array.0.heap, &self.0.heap)
        {
            match array.publish_selected(rows, work, projected)? {
                Publication::Ready => return Ok(Some(array.clone())),
                Publication::Full => return Ok(None),
                Publication::Conflict => {}
            }
        }
        // No published word changes. Old command leases keep the old table and
        // cells alive; the scalar owner retains only this replacement generation.
        let Some(mut array) = Self::new(device, self.0.heap.clone(), owner.count, true)? else {
            return Ok(None);
        };
        array.1 = Arc::downgrade(&owner);
        if !matches!(
            array.publish_selected(rows, work, projected)?,
            Publication::Ready
        ) {
            return Ok(None);
        }
        *current = Some(array.clone());
        super::super::stats::array_generation_forked();
        Ok(Some(array))
    }
}
