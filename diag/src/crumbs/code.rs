//! Marker word layout: kind in the top nibble, number in the low 28 bits.

use std::fmt;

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

    /// Text `vk_crumbs_report` prints for this kind, without the number.
    pub const fn phrase(self) -> &'static str {
        match self {
            Self::Nothing => "nothing",
            Self::Submit => "the start of a part of submission",
            Self::SubmitEnd => "the end of submission",
            Self::Upload => "the start of upload batch",
            Self::UploadEnd => "the end of upload batch",
            Self::Astc => "ASTC decode chunk",
            Self::Present => "the start of present",
            Self::PresentEnd => "the end of present",
            Self::Work => "the end of replay work",
        }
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

    pub const fn empty() -> Self {
        Self {
            kind: CrumbKind::Nothing,
            number: 0,
        }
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

impl fmt::Display for CrumbCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.word() == 0 {
            f.write_str("nothing yet")
        } else {
            write!(f, "{} {}", self.kind.phrase(), self.number)
        }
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

    #[test]
    fn describe_matches_the_device_loss_phrases() {
        assert_eq!(CrumbCode::empty().to_string(), "nothing yet");
        let numbered = CrumbCode::new(CrumbKind::Nothing, 3).unwrap();
        assert_eq!(numbered.to_string(), "nothing 3");
        let phrases = [
            (CrumbKind::Submit, "the start of a part of submission"),
            (CrumbKind::SubmitEnd, "the end of submission"),
            (CrumbKind::Upload, "the start of upload batch"),
            (CrumbKind::UploadEnd, "the end of upload batch"),
            (CrumbKind::Astc, "ASTC decode chunk"),
            (CrumbKind::Present, "the start of present"),
            (CrumbKind::PresentEnd, "the end of present"),
            (CrumbKind::Work, "the end of replay work"),
        ];
        for (kind, phrase) in phrases {
            let code = CrumbCode::new(kind, 8).unwrap();
            assert_eq!(code.to_string(), format!("{phrase} 8"));
        }
    }

}
