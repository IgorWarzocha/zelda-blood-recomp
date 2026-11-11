use super::Error;
use vk::graphics::api as v;

pub(super) fn topology(primitive: i32) -> Result<v::PrimitiveTopology, Error> {
    Ok(match primitive {
        0 => v::PrimitiveTopology::POINT_LIST,
        1 => v::PrimitiveTopology::LINE_LIST,
        3 => v::PrimitiveTopology::LINE_STRIP,
        4 => v::PrimitiveTopology::TRIANGLE_LIST,
        5 => v::PrimitiveTopology::TRIANGLE_STRIP,
        6 => v::PrimitiveTopology::TRIANGLE_FAN,
        10 => v::PrimitiveTopology::LINE_LIST_WITH_ADJACENCY,
        11 => v::PrimitiveTopology::LINE_STRIP_WITH_ADJACENCY,
        12 => v::PrimitiveTopology::TRIANGLE_LIST_WITH_ADJACENCY,
        13 => v::PrimitiveTopology::TRIANGLE_STRIP_WITH_ADJACENCY,
        14 => v::PrimitiveTopology::PATCH_LIST,
        _ => {
            return Err(Error::Unsupported(format!(
                "NVN primitive {primitive} requires topology lowering"
            )));
        }
    })
}
pub(super) fn compare(value: u64) -> Result<v::CompareOp, Error> {
    if !(1..=8).contains(&value) {
        return Err(Error::Unsupported(format!("NVN compare function {value}")));
    }
    Ok(v::CompareOp::from_raw(value as i32 - 1))
}
pub(super) fn stencil(value: u64) -> Result<v::StencilOp, Error> {
    if !(1..=8).contains(&value) {
        return Err(Error::Unsupported(format!("NVN stencil operation {value}")));
    }
    Ok(v::StencilOp::from_raw(value as i32 - 1))
}
pub(super) fn blend_factor(value: u64) -> Result<v::BlendFactor, Error> {
    Ok(match value {
        1 => v::BlendFactor::ZERO,
        2 => v::BlendFactor::ONE,
        3 => v::BlendFactor::SRC_COLOR,
        4 => v::BlendFactor::ONE_MINUS_SRC_COLOR,
        5 => v::BlendFactor::SRC_ALPHA,
        6 => v::BlendFactor::ONE_MINUS_SRC_ALPHA,
        7 => v::BlendFactor::DST_ALPHA,
        8 => v::BlendFactor::ONE_MINUS_DST_ALPHA,
        9 => v::BlendFactor::DST_COLOR,
        10 => v::BlendFactor::ONE_MINUS_DST_COLOR,
        11 => v::BlendFactor::SRC_ALPHA_SATURATE,
        16..=19 => {
            return Err(Error::Unsupported(
                "NVN dual-source fragment output lowering".into(),
            ));
        }
        97 => v::BlendFactor::CONSTANT_COLOR,
        98 => v::BlendFactor::ONE_MINUS_CONSTANT_COLOR,
        99 => v::BlendFactor::CONSTANT_ALPHA,
        100 => v::BlendFactor::ONE_MINUS_CONSTANT_ALPHA,
        _ => return Err(Error::Unsupported(format!("NVN blend factor {value}"))),
    })
}
pub(super) fn blend_op(value: u64) -> Result<v::BlendOp, Error> {
    Ok(match value {
        1 => v::BlendOp::ADD,
        2 => v::BlendOp::SUBTRACT,
        3 => v::BlendOp::REVERSE_SUBTRACT,
        4 => v::BlendOp::MIN,
        5 => v::BlendOp::MAX,
        _ => return Err(Error::Unsupported(format!("NVN blend equation {value}"))),
    })
}
pub(super) fn index(kind: i32) -> Result<(v::IndexType, u64), Error> {
    Ok(match kind {
        0 => (v::IndexType::UINT8_EXT, 1),
        1 => (v::IndexType::UINT16, 2),
        2 => (v::IndexType::UINT32, 4),
        _ => return Err(Error::Unsupported(format!("NVN index format {kind}"))),
    })
}
