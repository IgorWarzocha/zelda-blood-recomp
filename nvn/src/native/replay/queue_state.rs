//! Bindings belong to queues, including queues suspended on GPU events.
use super::{Executor, Range, binding_arrays, graphics, images};

pub(in crate::native) struct QueueState {
    pub(super) program: Option<u64>,
    pub(super) ubos: Box<[[Range; 18]; 8]>,
    pub(super) ssbos: Box<[[Range; 16]; 8]>,
    pub(super) roots: Box<[[[u32; 64]; 8]; 8]>,
    pub(super) native_bank_bytes: super::native_shader::BankBytes,
    pub(super) graphics: graphics::State,
    pub(super) images: images::Images,
    pub(super) copy_strides: [u64; 2],
    pub(super) recording_mode: u32,
    pub(in crate::native) release_epoch: Option<crate::native::ReplayEpoch>,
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
    pub(in super::super) fn check_health(&self) -> Result<(), super::Error> {
        if self.faulted {
            return Err(super::Error::Renderer(vk::Error::Device));
        }
        Ok(())
    }
}
