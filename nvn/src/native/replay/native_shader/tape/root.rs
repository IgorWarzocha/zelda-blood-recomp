//! Rebuild independent root and fault state from an admitted stage template.
use super::*;

impl Executor {
    pub(super) fn instantiate_tape_stage(
        &mut self,
        runtime: &Runtime,
        serial: u64,
        stage: &Stage,
        transients: &mut Vec<u64>,
    ) -> Result<Prepared, Error> {
        let product = &stage.product;
        let info = product.source_plan.analysis.program;
        let slot = info.stage.nvn_index();
        let mut fault_context = storage_fault::NativeContext::new(
            runtime,
            &mut self.native_fault_mappings,
            &self.native_bank_bytes,
            serial,
            info,
            &self.ubos[slot][..usize::from(info.driver.uniform_buffers)],
            &self.ssbos[slot][..usize::from(info.driver.storage_buffers)],
            storage_fault::NativeRecording {
                command: self.producer_command,
                replay_epoch: runtime.active_replay_epoch().ok(),
                recorded: self.gpu.recorded(),
            },
            false,
        );
        let mut root = stage.root.clone();
        let arena = state_arena::Banks::new().finish(&stage.hints, &stage.spans, false)?;
        let root_allocation::RootAllocation {
            buffer: state,
            address,
            fault_offset: offset,
            size,
        } = self.allocate_native_stage_root(&arena, &mut root)?;
        transients.push(state);
        let mut uses = stage.uses.clone();
        uses.push(vk::NativeBufferUse {
            buffer: state,
            offset: 0,
            size,
            write: true,
            stages: flags(info.stage),
        });
        fault_context.allocation(state, size, address, offset, &root, &stage.spans, &uses);
        let fault = storage_fault::native_check(
            state,
            offset,
            portable_stage(info.stage),
            product.identity,
            fault_context,
            false,
        );
        let mut diagnostic_constants =
            crate::native::frame_dump::physical::Constants::new(runtime, product.identity);
        diagnostic_constants.internal(state, address, size, &root);
        self.note_scene_fork_preparation(false, root.constants[0].bytes != 0);
        Ok(Prepared {
            product: product.clone(),
            root: address,
            state_specialization: state_specialization::snapshot(info.stage, &root),
            state,
            uses,
            images: stage.images.clone(),
            written: Vec::new(),
            image_writes: Vec::new(),
            fault,
            driver: None,
            diagnostic_constants,
            scene_graph: None,
            diagnostic_image_plan: None,
            snapshot: None,
            tape: None,
        })
    }
}
