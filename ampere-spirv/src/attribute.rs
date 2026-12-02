/// Guest attribute byte. Position is `0x70`. User vec4s occupy `0x80`..`0x280`.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub(crate) enum Slot {
    Position(u8),
    PointSize,
    User { location: u8, component: u8 },
    VertexIndex,
    InstanceIndex,
    BaseInstance,
    FragCoord(u8),
    FrontFacing,
    PrimitiveId,
    PointCoord(u8),
    ShadingRate,
}

pub(crate) fn slot(address: u32) -> Option<Slot> {
    if !address.is_multiple_of(4) {
        return None;
    }
    match address {
        0x05c => return Some(Slot::ShadingRate),
        0x060 => return Some(Slot::PrimitiveId),
        0x06c => return Some(Slot::PointSize),
        0x2f8 => return Some(Slot::InstanceIndex),
        0x2fc => return Some(Slot::VertexIndex),
        0x3fc => return Some(Slot::FrontFacing),
        0x2e0..=0x2e4 => return Some(Slot::PointCoord(((address - 0x2e0) / 4) as u8)),
        _ => {}
    }
    if (0x70..0x80).contains(&address) {
        return Some(Slot::Position(((address - 0x70) / 4) as u8));
    }
    if (0x80..0x280).contains(&address) {
        let relative = address - 0x80;
        return Some(Slot::User {
            location: (relative / 16) as u8,
            component: ((relative % 16) / 4) as u8,
        });
    }
    None
}
