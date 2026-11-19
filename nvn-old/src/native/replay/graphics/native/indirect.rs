//! Mesh launch parameters stay on GPU; immutable counts bound host expansion.
use super::*;
use crate::native::DeviceSession;
use crate::record::DrawMeshIndirect;
mod count;
pub(in crate::native::replay::graphics) use count::Bound as MeshCount;

#[derive(Clone, Copy)]
pub(in crate::native::replay::graphics) struct MeshLaunch {
    pub(in crate::native::replay::graphics) dispatch: g::MeshDispatch,
    /// GPU-converted {x,y,z,first}; never read back to patch stage parameters.
    pub(in crate::native::replay::graphics) parameters: Option<g::IndirectBuffer>,
}

impl Executor {
    pub(in crate::native::replay::graphics) fn graphics_mesh_native_indirect(
        &mut self,
        runtime: &DeviceSession,
        draw: &DrawMeshIndirect,
        state: &Snapshot,
    ) -> Result<(), Error> {
        if !state.render {
            return Ok(());
        }
        let max = u32::try_from(draw.max_draws).map_err(|_| Error::Argument)?;
        let (first, mut bounded) = match self.active.graphics.mesh_indirect {
            Some((saved, first, count, bounded)) if saved == *draw && count == max => {
                (first, bounded)
            }
            Some(_) => return Err(Error::Argument),
            None => (0, None),
        };
        let words = if draw.is_3d { 3u64 } else { 4 };
        let stride = if draw.stride <= 0 {
            words * 4
        } else {
            draw.stride as u64
        };
        if stride < words * 4 || stride % 4 != 0 {
            return Err(Error::Argument);
        }
        let program = self.native_mesh_arguments.ok_or_else(|| {
            Error::Argument.context("native mesh argument helper missing after startup preparation")
        })?;
        let mut transients = Vec::new();
        let result = (|| {
            let scratch = self.id()?;
            self.gpu
                .create_buffer(scratch, 16)
                .map_err(Error::Renderer)?;
            transients.push(scratch);
            let parameters = g::IndirectBuffer {
                buffer: scratch,
                offset: 0,
            };
            for index in first..max {
                if self.graphics_mesh_condition(runtime, state)? {
                    let address = draw
                        .address
                        .value()
                        .checked_add(
                            u64::from(index)
                                .checked_mul(stride)
                                .ok_or(Error::Argument)?,
                        )
                        .ok_or(Error::Argument)?;
                    let source = self.indirect_arguments(runtime, address, words * 4)?
                        .ok_or_else(|| Error::Unsupported("native mesh indirect record crosses physical mappings or lacks word alignment".into()))?;
                    let count = if draw.has_count {
                        Some(self.indirect_arguments(runtime, draw.count_address.value(), 4)?
                            .ok_or_else(|| Error::Unsupported("native mesh count crosses physical mappings or lacks word alignment".into()))?)
                    } else {
                        None
                    };
                    if (index == first || bounded.is_some_and(|bound| index >= bound.end))
                        && let Some(count) = count
                    {
                        bounded = self.native_mesh_count_bound(
                            runtime,
                            draw,
                            state,
                            count,
                            bounded,
                            &mut transients,
                        )?;
                    }
                    if let Some(bound) = bounded.filter(|bound| index >= bound.end) {
                        // No source stage can change this count, and this tail
                        // has zero mesh invocations. Preserve the driver's
                        // final register state without preparing empty draws.
                        self.active.graphics.mesh_first = 0;
                        self.active.graphics.mesh_dim = [0; 3];
                        self.active.graphics.mesh_initial_stage = bound.initial_stage;
                        if draw.multi {
                            self.active.graphics.mesh_index = max - 1;
                        }
                        count::suppressed(max, index, bound.end);
                        break;
                    }
                    let state_id = self.id()?;
                    // Every failure from this API is a renderer failure. The
                    // renderer owns partially created resources until teardown.
                    self.gpu
                        .transcode_native_mesh_arguments(
                            program, state_id, source, count, index, draw.is_3d, parameters,
                        )
                        .map_err(Error::Renderer)?;
                    transients.push(state_id);
                    self.active.graphics.mesh_first = 0;
                    self.active.graphics.mesh_dim = [0; 3];
                    if draw.multi {
                        self.active.graphics.mesh_index = index;
                    }
                    self.graphics_draw_native(
                        runtime,
                        state,
                        &Draw {
                            primitive: 4,
                            count: 1,
                            instances: 1,
                            first: 0,
                            base_vertex: 0,
                            first_instance: self.active.graphics.base_instance,
                            index: None,
                        },
                        None,
                        Some(MeshLaunch {
                            dispatch: g::MeshDispatch::Indirect {
                                buffer: scratch,
                                offset: 0,
                                count: 1,
                                stride: 16,
                            },
                            parameters: Some(parameters),
                        }),
                    )?;
                }
                self.note_guest_launch();
                self.active.graphics.mesh_indirect = Some((*draw, index + 1, max, bounded));
                if let Some(reason) =
                    self.recording_slice_reason(runtime, (index - first + 1) as usize)?
                {
                    self.recording_budget_yield = Some(reason);
                    return Err(Error::blocked_on_replay(runtime.active_replay_epoch()?));
                }
            }
            if draw.multi && draw.is_3d {
                self.active.graphics.mesh_index = 0;
            }
            self.active.graphics.mesh_indirect = None;
            Ok(())
        })();
        if !result
            .as_ref()
            .is_err_and(|error: &Error| error.renderer_failure())
        {
            for id in transients {
                self.gpu.destroy_buffer(id).map_err(Error::Renderer)?;
            }
        }
        if result.is_ok() {
            static REPORTED: std::sync::Once = std::sync::Once::new();
            REPORTED.call_once(|| eprintln!("nvn: native mesh indirect coordinates and workgroup bases stay on GPU; immutable count bounds omit inactive host preparation, per-record conversion preserves intervening producer dependencies and ordinary completion"));
        }
        result
    }
}
