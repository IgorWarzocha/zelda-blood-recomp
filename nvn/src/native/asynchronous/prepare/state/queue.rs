//! Commit a single inherited queue version after capture and enqueue succeed.
use super::*;

#[derive(Clone, Default)]
pub(in crate::native::asynchronous) struct QueueState {
    pub(super) uniforms: [[Range; 18]; 8],
    pub(super) storage: [[Range; 16]; 8],
    pub(in crate::native::asynchronous::prepare) programs: [Option<u64>; 8],
    pub(super) transfers: TransferInputs,
    pub(super) vertices: VertexInputs,
    pub(super) roots: NativeRootInputs,
}
