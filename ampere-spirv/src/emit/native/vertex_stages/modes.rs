//! Typed geometry/tessellation execution modes and vertex-array extent.
use super::*;

pub(super) fn declarations(
    guest: &Guest,
    spec: &Specialization,
) -> Result<(Vec<ExecutionMode>, u32), Error> {
    let mut modes = Vec::new();
    let input_vertices = match guest.stage {
        Stage::Geometry => {
            let input = spec.geometry_input.ok_or(Error::Control)?;
            modes.push(match input {
                GeometryInput::Points => ExecutionMode::InputPoints,
                GeometryInput::Lines => ExecutionMode::InputLines,
                GeometryInput::LinesAdjacency => ExecutionMode::InputLinesAdjacency,
                GeometryInput::Triangles => ExecutionMode::Triangles,
                GeometryInput::TrianglesAdjacency => ExecutionMode::InputTrianglesAdjacency,
            });
            modes.push(ExecutionMode::Invocations(LiteralInteger(
                guest.info.invocations,
            )));
            modes.push(match guest.info.output_topology {
                1 => ExecutionMode::OutputPoints,
                6 => ExecutionMode::OutputLineStrip,
                7 => ExecutionMode::OutputTriangleStrip,
                _ => return Err(Error::Control),
            });
            if guest.info.max_output_vertices == 0 {
                return Err(Error::Control);
            }
            modes.push(ExecutionMode::OutputVertices(LiteralInteger(
                guest.info.max_output_vertices,
            )));
            input.vertices()
        }
        Stage::TessControl => {
            if guest.info.max_output_vertices == 0 || guest.info.max_output_vertices > 32 {
                return Err(Error::Control);
            }
            modes.push(ExecutionMode::OutputVertices(LiteralInteger(
                guest.info.max_output_vertices,
            )));
            spec.patch_vertices
        }
        Stage::TessEval => {
            let tess = spec.tess_eval.ok_or(Error::Control)?;
            modes.push(match tess.domain {
                TessDomain::Triangles => ExecutionMode::Triangles,
                TessDomain::Quads => ExecutionMode::Quads,
                TessDomain::Isolines => ExecutionMode::Isolines,
            });
            modes.push(match tess.spacing {
                TessSpacing::Equal => ExecutionMode::SpacingEqual,
                TessSpacing::FractionalEven => ExecutionMode::SpacingFractionalEven,
                TessSpacing::FractionalOdd => ExecutionMode::SpacingFractionalOdd,
            });
            modes.push(if tess.clockwise {
                ExecutionMode::VertexOrderCw
            } else {
                ExecutionMode::VertexOrderCcw
            });
            if tess.point_mode {
                modes.push(ExecutionMode::PointMode);
            }
            spec.patch_vertices
        }
        _ => unreachable!(),
    };
    if input_vertices == 0 || input_vertices > 32 {
        return Err(Error::Control);
    }
    Ok((modes, input_vertices))
}
