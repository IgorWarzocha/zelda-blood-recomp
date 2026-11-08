/// HIPC message type. Values 4, 5, 6, and 7 are CMIF. Values of 16 and above
/// are TIPC, and the raw type is the TIPC command.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HipcKind {
    Close,
    Request,
    Control,
    RequestWithContext,
    ControlWithContext,
    TipcClose,
    Tipc(u32),
    Other(u32),
}

impl HipcKind {
    pub const fn from_raw(raw: u32) -> Self {
        match raw {
            2 => Self::Close,
            4 => Self::Request,
            5 => Self::Control,
            6 => Self::RequestWithContext,
            7 => Self::ControlWithContext,
            15 => Self::TipcClose,
            16.. => Self::Tipc(raw),
            other => Self::Other(other),
        }
    }

    pub const fn raw(self) -> u32 {
        match self {
            Self::Close => 2,
            Self::Request => 4,
            Self::Control => 5,
            Self::RequestWithContext => 6,
            Self::ControlWithContext => 7,
            Self::TipcClose => 15,
            Self::Tipc(raw) | Self::Other(raw) => raw,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kind_roundtrip() {
        for raw in [0, 2, 3, 4, 5, 6, 7, 14, 15, 16, 40] {
            assert_eq!(HipcKind::from_raw(raw).raw(), raw);
        }
        assert_eq!(HipcKind::from_raw(16), HipcKind::Tipc(16));
        assert_eq!(HipcKind::from_raw(4), HipcKind::Request);
    }
}
