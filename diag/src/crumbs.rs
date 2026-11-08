//! Device-loss breadcrumb codes from `runtime/vk_crumbs.c`.
//!
//! A marker word stores the kind in the top 4 bits and the number in the low 28.
//! After a device loss, word 0 is the newest point the GPU reached and word 1 is
//! the newest point it had finished. The host-coherent buffer stays with the device
//! owner. Marking and reading are not wired.

use crate::Error;

/// `VK_CRUMB_*` in `runtime/vk.h`. Zero is the empty marker `describe` calls "nothing".
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
#[repr(u8)]
pub enum CrumbKind {
    Nothing = 0,
    Submit = 1,
    SubmitEnd = 2,
    Upload = 3,
    UploadEnd = 4,
    Astc = 5,
    Present = 6,
    PresentEnd = 7,
    Work = 8,
}

impl CrumbKind {
    pub const fn nibble(self) -> u8 {
        self as u8
    }

    pub const fn from_nibble(nibble: u8) -> Option<Self> {
        Some(match nibble {
            0 => Self::Nothing,
            1 => Self::Submit,
            2 => Self::SubmitEnd,
            3 => Self::Upload,
            4 => Self::UploadEnd,
            5 => Self::Astc,
            6 => Self::Present,
            7 => Self::PresentEnd,
            8 => Self::Work,
            _ => return None,
        })
    }
}

/// Kind plus a 28-bit number.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct CrumbCode {
    kind: CrumbKind,
    number: u32,
}

impl CrumbCode {
    pub const NUMBER_MAX: u32 = 0x0fff_ffff;

    pub const fn new(kind: CrumbKind, number: u32) -> Option<Self> {
        if number > Self::NUMBER_MAX {
            None
        } else {
            Some(Self { kind, number })
        }
    }

    pub const fn kind(self) -> CrumbKind {
        self.kind
    }

    pub const fn number(self) -> u32 {
        self.number
    }

    /// Top 4 bits are the kind. Low 28 bits are the number.
    pub const fn word(self) -> u32 {
        ((self.kind as u32) << 28) | self.number
    }

    pub const fn from_word(word: u32) -> Option<Self> {
        let kind = match CrumbKind::from_nibble((word >> 28) as u8) {
            Some(kind) => kind,
            None => return None,
        };
        Some(Self {
            kind,
            number: word & Self::NUMBER_MAX,
        })
    }
}

/// Reached marker and finished marker after a device loss.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct CrumbPair {
    pub reached: CrumbCode,
    pub finished: CrumbCode,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum CrumbPhase {
    Unarmed,
    Armed,
}

/// Breadcrumb owner. The phase is visible; GPU writes are not wired.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct Breadcrumbs {
    phase: CrumbPhase,
}

impl Breadcrumbs {
    pub const fn unarmed() -> Self {
        Self {
            phase: CrumbPhase::Unarmed,
        }
    }

    pub const fn phase(self) -> CrumbPhase {
        self.phase
    }

    pub const fn mark(self, code: CrumbCode) -> Result<Self, Error> {
        let _code = (self.phase, code);
        Err(Error::Unimplemented)
    }

    pub const fn pair(self) -> Result<CrumbPair, Error> {
        let _phase = self.phase;
        Err(Error::Unimplemented)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn word_packs_kind_in_the_top_nibble() {
        let code = CrumbCode::new(CrumbKind::Work, 42).unwrap();
        assert_eq!(code.word(), (8 << 28) | 42);
        let back = CrumbCode::from_word(code.word()).unwrap();
        assert_eq!(back.kind(), CrumbKind::Work);
        assert_eq!(back.number(), 42);
        assert!(CrumbCode::new(CrumbKind::Submit, CrumbCode::NUMBER_MAX).is_some());
        assert!(CrumbCode::new(CrumbKind::Submit, CrumbCode::NUMBER_MAX + 1).is_none());
        assert!(CrumbCode::from_word(0xf000_0000).is_none());
        assert_eq!(CrumbCode::from_word(0).unwrap().kind(), CrumbKind::Nothing);
    }
}
