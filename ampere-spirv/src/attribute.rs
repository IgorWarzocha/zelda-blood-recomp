/// Guest attribute byte, in the same map the Maxwell translator uses.
/// Position is `0x70`. User vec4s occupy `0x80` through `0x280`.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub(crate) enum Slot {
    Position(u8),
    User { location: u8, component: u8 },
}

pub(crate) fn slot(address: u32, load: bool) -> Option<Slot> {
    if !address.is_multiple_of(4) {
        return None;
    }
    if (0x70..0x80).contains(&address) {
        if load {
            return None;
        }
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
