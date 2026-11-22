//! A physical invocation retains its original executable and exclusive input/preprocess slots.
use super::{
    Shape, abi,
    layout::{Layout, Slot},
    storage::RECORD_OFFSET,
};
use crate::{Error, Pipeline, context::Context};
use ash::vk;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering::Relaxed},
};

pub(crate) struct Run {
    layout: Arc<Layout>,
    slot: Option<Slot>,
    _pipeline: Pipeline,
    executable: vk::Pipeline,
    count: u32,
    recorded: AtomicBool,
}
impl Run {
    pub fn prepare(
        ctx: &Context,
        pipeline: &Pipeline,
        shape: &Shape,
        records: &[u8],
        count: u32,
        prefer: impl Fn(&dyn std::any::Any) -> bool,
    ) -> Result<Option<Arc<Self>>, Error> {
        if !std::ptr::eq(ctx, pipeline.0.ctx.as_ref()) {
            return Err(Error::WrongDevice);
        }
        let Some(engine) = ctx.generated.as_ref() else {
            return Ok(None);
        };
        let Some(caps) = ctx.caps.generated_commands else {
            return Ok(None);
        };
        if count < 2 || count > caps.max_sequences {
            return Ok(None);
        }
        if u64::from(shape.stride()) * u64::from(count) != records.len() as u64 {
            return Err(Error::Invalid("generated record count/stride"));
        }
        let Some(executable) = pipeline.executable()? else {
            return Ok(None);
        };
        let Some(layout) = engine.layout(shape)? else {
            return Ok(None);
        };
        let mut slot = layout.lease(pipeline, count, prefer)?;
        let mut written =
            slot.stream
                .write_changed(records, shape.stride() as usize, &mut slot.previous)?;
        if slot.previous_count != count {
            slot.stream.write_count(count)?;
            slot.previous_count = count;
            written += 4;
        }
        layout
            .stats
            .input_bytes
            .fetch_add(records.len() as u64 + 4, Relaxed);
        layout
            .stats
            .written_bytes
            .fetch_add(written as u64, Relaxed);
        layout.stats.prepared.fetch_add(1, Relaxed);
        Ok(Some(Arc::new(Self {
            layout,
            slot: Some(slot),
            _pipeline: pipeline.clone(),
            executable,
            count,
            recorded: AtomicBool::new(false),
        })))
    }
    /// Stable across sequential leases of this physical storage. It does not
    /// establish that any current resources or command-buffer state match.
    pub fn slot_id(&self) -> u64 {
        self.slot.as_ref().unwrap().stream.address
    }

    /// Only a newly leased, uniquely owned invocation may replace its native
    /// template. Returned slots have no outstanding physical consumers.
    pub fn take_native<T: std::any::Any + Send + Sync>(&mut self) -> Option<Box<T>> {
        let slot = self.slot.as_mut().unwrap();
        slot.native_bytes = 0;
        slot.native.take().and_then(|native| native.downcast().ok())
    }

    pub fn set_native<T: std::any::Any + Send + Sync>(
        &mut self,
        native: Box<T>,
        estimated_bytes: u64,
    ) {
        let slot = self.slot.as_mut().unwrap();
        slot.native = Some(native);
        slot.native_bytes = estimated_bytes;
    }

    /// The caller has installed matching graphics/heap state and all original
    /// resource dependencies. Primary only, without SIMULTANEOUS_USE. The same
    /// Run may remain retained across submissions of its one recorded command.
    pub fn record(&self, command: vk::CommandBuffer) {
        assert!(
            !self.recorded.swap(true, Relaxed),
            "generated Run recorded twice"
        );
        let slot = self.slot.as_ref().unwrap();
        let pipeline_info = abi::PipelineInfo::new(self.executable);
        let info = abi::CommandsInfo {
            s_type: abi::tag(4),
            p_next: (&pipeline_info as *const abi::PipelineInfo).cast(),
            stages: self.layout.shape.stages,
            execution_set: 0,
            layout: self.layout.handle,
            indirect_address: slot.stream.address + RECORD_OFFSET as u64,
            indirect_size: slot.stream.size - RECORD_OFFSET as u64,
            preprocess_address: slot.scratch.as_ref().map_or(0, |s| s.address),
            preprocess_size: slot.scratch.as_ref().map_or(0, |s| s.size),
            max_sequences: slot.capacity,
            sequence_count_address: slot.stream.address,
            max_draw_count: 1,
        };
        // Implicit preprocessing observes these exact records and current
        // graphics/predicate state, without an extra host round trip or queue cut.
        unsafe { (self.layout.api.execute)(command, vk::FALSE, &info) };
        self.layout.stats.recorded.fetch_add(1, Relaxed);
        self.layout
            .stats
            .sequences
            .fetch_add(u64::from(self.count), Relaxed);
    }
}
impl Drop for Run {
    fn drop(&mut self) {
        if let Some(slot) = self.slot.take() {
            self.layout.recycle(slot);
        }
    }
}
