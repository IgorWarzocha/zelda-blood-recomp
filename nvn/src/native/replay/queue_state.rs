//! Bindings belong to queues, including queues suspended on GPU events.
use super::{Executor, Range, binding_arrays, graphics, images};

pub(super) struct QueueState {
    pub(super) program: Option<u64>,
    pub(super) ubos: Box<[[Range; 18]; 8]>,
    pub(super) ssbos: Box<[[Range; 16]; 8]>,
    pub(super) roots: Box<[[[u32; 64]; 8]; 8]>,
    pub(super) native_bank_bytes: super::native_shader::BankBytes,
    pub(super) graphics: graphics::State,
    pub(super) images: images::Images,
    pub(super) copy_strides: [u64; 2],
    pub(super) recording_mode: u32,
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
    pub(super) fn fork(&self) -> Self {
        Self {
            program: self.program,
            ubos: self.ubos.clone(),
            ssbos: self.ssbos.clone(),
            roots: self.roots.clone(),
            native_bank_bytes: self.native_bank_bytes.clone(),
            graphics: self.graphics.clone(),
            images: self.images.bindings(),
            copy_strides: self.copy_strides,
            recording_mode: self.recording_mode,
            release_epoch: self.release_epoch,
        }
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
