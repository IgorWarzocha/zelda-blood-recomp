//! Original NVN dependency domains. Immutable descriptor and depth-cache state
//! belongs to native resource owners; it is not a queue-wide memory dependency.
use crate::Error;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Barrier {
    kind: Kind,
    bits: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Kind {
    Global,
    Guest,
    TiledCache,
}

impl Barrier {
    pub const fn global() -> Self {
        Self {
            kind: Kind::Global,
            bits: 0,
        }
    }

    /// NVNbarrierBits: primitive, fragment, tiled-fragment, indirect, texture,
    /// shader, texture-descriptor and ZCull domains occupy bits 0 through 7.
    pub const fn guest(bits: u32) -> Self {
        Self {
            kind: Kind::Guest,
            bits,
        }
    }

    /// The original action remains distinct from a guest memory barrier.
    pub fn tiled_cache(action: u32) -> Result<Self, Error> {
        if !(1..=6).contains(&action) {
            return Err(Error::Invalid("invalid NVN tiled-cache action"));
        }
        Ok(Self {
            kind: Kind::TiledCache,
            bits: action,
        })
    }

    pub(crate) fn unknown(self) -> bool {
        self.kind == Kind::Guest && self.bits & !0xff != 0
    }

    pub(crate) fn global_scope(self) -> bool {
        self.kind == Kind::Global || self.unknown()
    }

    pub(crate) fn guest_bits(self) -> Option<u32> {
        (self.kind == Kind::Guest).then_some(self.bits)
    }

    pub(crate) fn tiled_action(self) -> Option<u32> {
        (self.kind == Kind::TiledCache).then_some(self.bits)
    }
}
