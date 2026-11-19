use super::{Error, Executor};
use crate::native::DeviceSession;
use crate::record::{DrawMesh, DrawMeshIndirect};
use vk::graphics as g;

impl Executor {
    pub(super) fn graphics_mesh_condition(
        &mut self,
        runtime: &DeviceSession,
        state: &super::state::Snapshot,
    ) -> Result<bool, Error> {
        self.graphics_render_gate(runtime, state.render, state.condition)
    }

    pub(in crate::native::replay) fn graphics_mesh(
        &mut self,
        runtime: &DeviceSession,
        draw: &DrawMesh,
    ) -> Result<(), Error> {
        self.active.graphics.mesh_first = draw.first;
        if draw.is_3d {
            self.active.graphics.mesh_dim = draw.count;
        }
        let state = self.active.graphics.snapshot.clone();
        if (draw.is_3d && draw.count.contains(&0)) || (!draw.is_3d && draw.count[0] == 0) {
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
                first_instance: self.active.graphics.base_instance,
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

    pub(in crate::native::replay) fn graphics_mesh_indirect(
        &mut self,
        runtime: &DeviceSession,
        draw: &DrawMeshIndirect,
    ) -> Result<(), Error> {
        if draw.max_draws <= 0 {
            return Ok(());
        }
        let state = self.active.graphics.snapshot.clone();
        self.graphics_mesh_native_indirect(runtime, draw, &state)
    }
}
