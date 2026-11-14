use super::{Error, Executor, Runtime};
use crate::record::{CounterCompare, DrawMesh, DrawMeshIndirect};
use vk::graphics as g;

impl Executor {
    pub(super) fn graphics_mesh_condition(
        &mut self,
        runtime: &Runtime,
        state: &super::state::Snapshot,
    ) -> Result<bool, Error> {
        if let Some(condition) = state.condition {
            self.materialize_texture_address(runtime, condition.address.value(), 24)?;
            let a = runtime.gpu_read(condition.address.value(), 8)?;
            let b = runtime.gpu_read(
                condition
                    .address
                    .value()
                    .checked_add(16)
                    .ok_or(Error::Argument)?,
                8,
            )?;
            let enabled = match condition.compare {
                CounterCompare::Equal => a == b,
                CounterCompare::NotEqual => a != b,
            };
            if !enabled {
                return Ok(false);
            }
        }
        Ok(true)
    }

    pub(super) fn graphics_mesh(
        &mut self,
        runtime: &Runtime,
        draw: &DrawMesh,
    ) -> Result<(), Error> {
        self.graphics.mesh_first = draw.first;
        if draw.is_3d {
            self.graphics.mesh_dim = draw.count;
        }
        let state = self.graphics.snapshot.clone();
        if (draw.is_3d && draw.count.contains(&0))
            || (!draw.is_3d && draw.count[0] == 0)
            || !state.render
        {
            return Ok(());
        }
        if !self.graphics_mesh_condition(runtime, &state)? {
            return Ok(());
        }
        self.graphics_draw_native(
            runtime,
            &state,
            &super::draw::Draw {
                primitive: 4,
                count: 1,
                instances: 1,
                first: 0,
                base_vertex: 0,
                first_instance: self.graphics.base_instance,
                index: None,
            },
            None,
            Some(super::native::MeshLaunch {
                dispatch: g::MeshDispatch::Direct(if draw.is_3d {
                    draw.count
                } else {
                    [draw.count[0], 1, 1]
                }),
                parameters: None,
            }),
        )
    }

    pub(super) fn graphics_mesh_indirect(
        &mut self,
        runtime: &Runtime,
        draw: &DrawMeshIndirect,
    ) -> Result<(), Error> {
        if draw.max_draws <= 0 {
            return Ok(());
        }
        let state = self.graphics.snapshot.clone();
        self.graphics_mesh_native_indirect(runtime, draw, &state)
    }
}
