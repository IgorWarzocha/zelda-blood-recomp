//! Bindings belong to queues, including queues suspended on GPU events.
use super::{Executor, Range, binding_arrays, graphics, images};

pub(super) struct QueueState {
    program: Option<u64>,
    ubos: Box<[[Range; 18]; 8]>,
    ssbos: Box<[[Range; 16]; 8]>,
    roots: Box<[[[u32; 64]; 8]; 8]>,
    native_bank_bytes: super::native_shader::BankBytes,
    graphics: graphics::State,
    images: images::Images,
    copy_strides: [u64; 2],
    recording_mode: u32,
    pub(super) release_epoch: Option<crate::native::ReplayEpoch>,
}

impl Default for QueueState {
    fn default() -> Self {
        Self {
            program: None,
            ubos: binding_arrays::filled([Range::default(); 18]),
            ssbos: binding_arrays::filled([Range::default(); 16]),
            roots: binding_arrays::filled([[0; 64]; 8]),
            native_bank_bytes: Default::default(),
            graphics: graphics::State::default(),
            images: images::Images::default(),
            copy_strides: [0; 2],
            recording_mode: 0,
            release_epoch: None,
        }
    }
}

impl QueueState {
    /// Lookahead owns an independent binding version, unlike a queue handoff.
    pub(super) fn bindings(executor: &Executor) -> Self {
        Self {
            program: executor.program,
            ubos: executor.ubos.clone(),
            ssbos: executor.ssbos.clone(),
            roots: executor.roots.clone(),
            native_bank_bytes: executor.native_bank_bytes.clone(),
            graphics: executor.graphics.clone(),
            images: executor.images.bindings(),
            copy_strides: executor.copy_strides,
            recording_mode: executor.recording_mode,
            release_epoch: executor.release_epoch,
        }
    }

    pub(super) fn swap(&mut self, executor: &mut Executor) {
        use std::mem::swap;
        swap(&mut self.program, &mut executor.program);
        swap(&mut self.ubos, &mut executor.ubos);
        swap(&mut self.ssbos, &mut executor.ssbos);
        swap(&mut self.roots, &mut executor.roots);
        swap(&mut self.native_bank_bytes, &mut executor.native_bank_bytes);
        swap(&mut self.graphics, &mut executor.graphics);
        swap(&mut self.images, &mut executor.images);
        swap(&mut self.copy_strides, &mut executor.copy_strides);
        swap(&mut self.recording_mode, &mut executor.recording_mode);
        swap(&mut self.release_epoch, &mut executor.release_epoch);
    }
}

impl Executor {
    pub(in crate::native) fn healthy(&self) -> bool {
        !self.faulted
    }
    pub(in super::super) fn queue_idle(&self, queue: u64) -> Result<(), super::Error> {
        if self.faulted {
            return Err(super::Error::Renderer(vk::Error::Device));
        }
        if self.pending.contains_key(&queue) {
            return Err(super::Error::Unsupported(
                "queue still awaits an event".into(),
            ));
        }
        Ok(())
    }

    pub(in super::super) fn reset_queue(&mut self, queue: u64) -> Result<(), super::Error> {
        self.queue_idle(queue)?;
        // Native pipelines are device-owned and shared across queues, including
        // startup-prepared recipes. Reset only this queue's bindings, never the
        // compiled objects another queue (or the next replay) can reuse.
        self.queues.remove(&queue);
        Ok(())
    }
}
