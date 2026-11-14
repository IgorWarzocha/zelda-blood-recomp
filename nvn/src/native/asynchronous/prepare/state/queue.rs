//! One queue's inherited input state crosses the owned preparation boundary.
use super::*;

pub(in crate::native::asynchronous::prepare) struct QueueState {
    uniforms: [[Range; 18]; 8],
    storage: [[Range; 16]; 8],
    programs: [Option<u64>; 8],
    transfers: TransferInputs,
    vertices: VertexInputs,
    roots: NativeRootInputs,
}

impl QueueState {
    pub(in crate::native::asynchronous::prepare) fn capture(runtime: &Runtime, queue: u64) -> Self {
        let scheduler = &runtime.asynchronous;
        Self {
            uniforms: scheduler.bindings.get(&queue).copied().unwrap_or_default(),
            storage: scheduler
                .storage_bindings
                .get(&queue)
                .copied()
                .unwrap_or_default(),
            programs: scheduler
                .program_bindings
                .get(&queue)
                .copied()
                .unwrap_or_default(),
            transfers: scheduler
                .transfer_inputs
                .get(&queue)
                .cloned()
                .unwrap_or_default(),
            vertices: scheduler
                .vertex_inputs
                .get(&queue)
                .cloned()
                .unwrap_or_default(),
            roots: scheduler
                .native_roots
                .get(&queue)
                .cloned()
                .unwrap_or_default(),
        }
    }

    pub(in crate::native::asynchronous::prepare) fn install(
        self,
        runtime: &mut Runtime,
        queue: u64,
    ) {
        let scheduler = &mut runtime.asynchronous;
        scheduler.bindings.insert(queue, self.uniforms);
        scheduler.storage_bindings.insert(queue, self.storage);
        scheduler.program_bindings.insert(queue, self.programs);
        scheduler.transfer_inputs.insert(queue, self.transfers);
        scheduler.vertex_inputs.insert(queue, self.vertices);
        scheduler.native_roots.insert(queue, self.roots);
    }
}
