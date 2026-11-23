//! A physical invocation retains its original executable and exclusive input/preprocess slots.
use super::{
    Shape, abi,
    layout::{Layout, Slot},
    storage::{PREDICATE_OFFSET, RECORD_OFFSET},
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
    publication: [u64; 2],
}
impl Run {
    pub fn prepare(
        ctx: &Context,
        pipeline: &Pipeline,
        shape: &Shape,
        records: &[u8],
        count: u32,
        explicit: bool,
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
        if u64::from(shape.stride()) * u64::from(count) != records.len() as u64 {
            return Err(Error::Invalid("generated record count/stride"));
        }
        let Some(executable) = pipeline.executable()? else {
            return Ok(None);
        };
        let Some(layout) = engine.layout(shape, explicit)? else {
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
            publication: [records.len() as u64 + 4, written as u64],
        })))
    }
    pub fn explicit_preprocess(&self) -> bool {
        self.layout.explicit
    }

    pub fn publication(&self) -> [u64; 2] {
        self.publication
    }

    /// Update only under the exclusive retired whole-programme lease.
    pub fn update(&mut self, records: &[u8], count: u32) -> Result<[u64; 2], Error> {
        let slot = self.slot.as_mut().unwrap();
        if count == 0
            || count > slot.capacity
            || records.len() as u64 != u64::from(count) * u64::from(self.layout.shape.stride())
        {
            return Err(Error::Invalid("retained generated record shape"));
        }
        let mut written = slot.stream.write_changed(
            records,
            self.layout.shape.stride() as usize,
            &mut slot.previous,
        )?;
        if slot.previous_count != count {
            slot.stream.write_count(count)?;
            slot.previous_count = count;
            written += 4;
        }
        self.count = count;
        Ok([records.len() as u64 + 4, written as u64])
    }

    pub fn retained_bytes(&self) -> u64 {
        self.slot.as_ref().unwrap().bytes()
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
    pub fn record(&self, command: vk::CommandBuffer, preprocess: Option<vk::CommandBuffer>) {
        assert_eq!(self.layout.explicit, preprocess.is_some());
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
        // Snapshot this exact recording state. The caller puts this companion
        // before execution and publishes all preprocess writes with one barrier.
        // Predicated regions stay implicit at their original ordered byte cut.
        unsafe {
            if let Some(preprocess) = preprocess {
                (self.layout.api.preprocess)(preprocess, &info, command);
            }
            (self.layout.api.execute)(command, u32::from(self.layout.explicit), &info);
        }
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
