//! A physical invocation retains its original executable and exclusive input/preprocess slots.
use super::{
    Shape,
    layout::{Execution, Layout, Slot},
    storage::{PREDICATE_OFFSET, RECORD_OFFSET},
};
use crate::{Error, Pipeline, context::Context, execute::Launch};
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
        launches: &[&Launch],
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
        if count == 0 || count > caps.max_sequences {
            return Ok(None);
        }
        if launches.len() != count as usize {
            return Err(Error::Invalid("generated record count/stride"));
        }
        let Some(executable) = pipeline.executable()? else {
            return Ok(None);
        };
        let Some(layout) = engine.layout(shape, false)? else {
            return Ok(None);
        };
        let mut slot = layout.lease(pipeline, count, prefer)?;
        let stride = shape.stride() as usize;
        let mut written = 0;
        for (index, launch) in launches.iter().enumerate() {
            let start = RECORD_OFFSET + index * stride;
            written += slot
                .stream
                .publish(&mut slot.previous, start..start + stride, |row| {
                    let (stages, heap) = launch.generated_push()?;
                    row.write(unsafe {
                        std::slice::from_raw_parts(
                            stages.as_ptr().cast(),
                            std::mem::size_of_val(stages),
                        )
                    })?;
                    row.write(heap)?;
                    launch
                        .draw()
                        .ok_or(Error::Invalid("generated non-draw launch"))?
                        .visit_generated_inputs(|_, bytes| row.write(bytes).map(|_| ()))
                })?;
        }
        if slot.previous_count != count {
            slot.stream.write_count(count)?;
            slot.previous_count = count;
            written += 4;
        }
        layout
            .stats
            .input_bytes
            .fetch_add(u64::from(shape.stride()) * u64::from(count) + 4, Relaxed);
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

    /// The caller admits the original predicate source as a COPY/TRANSFER_READ
    /// and records this outside rendering before the retained draw body. The
    /// destination is private to this physical lease through completion.
    pub fn copy_predicate(&self, cmd: vk::CommandBuffer, source: vk::Buffer, offset: u64) {
        assert!(
            self.layout.conditional.is_some(),
            "generated predicate unsupported"
        );
        let stream = &self.slot.as_ref().unwrap().stream;
        let copy = [vk::BufferCopy::default()
            .src_offset(offset)
            .dst_offset(PREDICATE_OFFSET)
            .size(4)];
        let dependency = [vk::BufferMemoryBarrier2::default()
            .src_stage_mask(vk::PipelineStageFlags2::COPY)
            .src_access_mask(vk::AccessFlags2::TRANSFER_WRITE)
            .dst_stage_mask(vk::PipelineStageFlags2::CONDITIONAL_RENDERING_EXT)
            .dst_access_mask(vk::AccessFlags2::CONDITIONAL_RENDERING_READ_EXT)
            .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
            .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
            .buffer(stream.handle)
            .offset(PREDICATE_OFFSET)
            .size(4)];
        let device = self.layout.device.device();
        unsafe {
            device.cmd_copy_buffer(cmd, source, stream.handle, &copy);
            device.cmd_pipeline_barrier2(
                cmd,
                &vk::DependencyInfo::default().buffer_memory_barriers(&dependency),
            );
        }
    }

    /// Only guest draw commands belong in this block. The original predicate
    /// has already been copied at its ordered cut into the stable slot word.
    pub fn conditional(&self, cmd: vk::CommandBuffer, action: impl FnOnce()) {
        let api = self
            .layout
            .conditional
            .as_ref()
            .expect("generated predicate unsupported");
        let stream = &self.slot.as_ref().unwrap().stream;
        unsafe {
            (api.fp().cmd_begin_conditional_rendering_ext)(
                cmd,
                &vk::ConditionalRenderingBeginInfoEXT::default()
                    .buffer(stream.handle)
                    .offset(PREDICATE_OFFSET),
            );
        }
        action();
        unsafe { (api.fp().cmd_end_conditional_rendering_ext)(cmd) };
    }

    /// The caller has installed matching graphics/heap state and all original
    /// resource dependencies. Primary only, without SIMULTANEOUS_USE. The same
    /// Run may remain retained across submissions of its one recorded command.
    pub fn record(&self, command: vk::CommandBuffer) {
        assert!(
            !self.layout.explicit,
            "generated islands preprocess implicitly"
        );
        assert!(
            !self.recorded.swap(true, Relaxed),
            "generated Run recorded twice"
        );
        let slot = self.slot.as_ref().unwrap();
        self.layout.record_execution(
            command,
            None,
            self.executable,
            Execution {
                indirect: [
                    slot.stream.address + RECORD_OFFSET as u64,
                    slot.stream.size - RECORD_OFFSET as u64,
                ],
                scratch: slot
                    .scratch
                    .as_ref()
                    .map_or([0; 2], |s| [s.address, s.size]),
                count_address: slot.stream.address,
                capacity: slot.capacity,
            },
            self.count,
        );
    }
}
impl Drop for Run {
    fn drop(&mut self) {
        if let Some(slot) = self.slot.take() {
            self.layout.recycle(slot);
        }
    }
}
