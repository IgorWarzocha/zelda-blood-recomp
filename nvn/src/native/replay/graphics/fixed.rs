//! One guest fixed-state derivation for baked recipes and current native draws.
use super::{Error, Executor, enums, state::Snapshot};
use vk::graphics::{self as g, api as v};

impl Executor {
    pub(super) fn graphics_fixed_state(
        &self,
        state: &Snapshot,
        topology: v::PrimitiveTopology,
        depth_format: v::Format,
        stencil_format: v::Format,
        mesh: bool,
    ) -> Result<(g::RasterState, g::DepthState), Error> {
        let d = state.depth;
        let front = v::StencilOpState::default()
            .compare_op(enums::compare((d >> 7) & 15)?)
            .fail_op(enums::stencil((d >> 15) & 15)?)
            .pass_op(enums::stencil((d >> 19) & 15)?)
            .depth_fail_op(enums::stencil((d >> 23) & 15)?)
            .compare_mask(state.stencil[0][0])
            .write_mask(state.stencil[0][1])
            .reference(state.stencil[0][2]);
        let back = v::StencilOpState::default()
            .compare_op(enums::compare((d >> 11) & 15)?)
            .fail_op(enums::stencil((d >> 27) & 15)?)
            .pass_op(enums::stencil((d >> 31) & 15)?)
            .depth_fail_op(enums::stencil((d >> 35) & 15)?)
            .compare_mask(state.stencil[1][0])
            .write_mask(state.stencil[1][1])
            .reference(state.stencil[1][2]);
        let polygon = (state.polygon >> 3) & 3;
        if polygon > 2 {
            return Err(Error::Unsupported("NVN polygon mode".into()));
        }
        let offset_mask = (state.polygon >> 5) & 7;
        let offset = offset_mask
            & match topology {
                v::PrimitiveTopology::POINT_LIST => 1,
                v::PrimitiveTopology::LINE_LIST
                | v::PrimitiveTopology::LINE_STRIP
                | v::PrimitiveTopology::LINE_LIST_WITH_ADJACENCY
                | v::PrimitiveTopology::LINE_STRIP_WITH_ADJACENCY => 2,
                _ => 1 << polygon,
            }
            != 0;
        let raster = g::RasterState {
            polygon: v::PolygonMode::from_raw(2 - polygon as i32),
            cull: v::CullModeFlags::from_raw(state.polygon & 3),
            front: if state.polygon & 4 != 0 {
                v::FrontFace::COUNTER_CLOCKWISE
            } else {
                v::FrontFace::CLOCKWISE
            },
            depth_clamp: state.depth_clamp,
            discard: state.discard,
            depth_bias: offset.then_some(state.polygon_offset),
            line_width: state.line_width,
            provoking_vertex_last: !mesh && self.gpu.supports_provoking_last(),
        };
        let depth = g::DepthState {
            test: d & 1 != 0 && depth_format != v::Format::UNDEFINED,
            write: d & 2 != 0 && depth_format != v::Format::UNDEFINED,
            compare: enums::compare((d >> 2) & 15)?,
            stencil: d & 64 != 0 && stencil_format != v::Format::UNDEFINED,
            front,
            back,
        };
        Ok((raster, depth))
    }
}
