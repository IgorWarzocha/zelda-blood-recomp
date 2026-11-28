//! Device-loss breadcrumb codes from `runtime/vk_crumbs.c`.
//!
//! A marker word stores the kind in the top 4 bits and the number in the low 28.
//! After a device loss, word 0 is the newest point the GPU reached and word 1 is
//! the newest point it had finished. The host-coherent buffer stays with the device
//! owner. This module records those two words. It does not submit marker commands.

use std::fmt;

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

/// Breadcrumb words.
///
/// [`Self::mark`] is the top-of-pipe write (word 0, reached). [`Self::finish`] is
/// the bottom-of-pipe write (word 1, finished). A lost device is the state where
/// those two codes differ. Unarmed calls do not change the words.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct Breadcrumbs {
    phase: CrumbPhase,
    reached: CrumbCode,
    finished: CrumbCode,
}

impl Breadcrumbs {
    pub const fn unarmed() -> Self {
        Self {
            phase: CrumbPhase::Unarmed,
            reached: CrumbCode::empty(),
            finished: CrumbCode::empty(),
        }
    }

    pub const fn phase(self) -> CrumbPhase {
        self.phase
    }

    /// Starts a marker buffer. A second call leaves the recorded words alone.
    pub fn arm(&mut self) {
        if self.phase == CrumbPhase::Armed {
            return;
        }
        self.phase = CrumbPhase::Armed;
        self.reached = CrumbCode::empty();
        self.finished = CrumbCode::empty();
    }

    pub fn release(&mut self) {
        *self = Self::unarmed();
    }

    /// Top-of-pipe write of `code` into the reached word.
    pub fn mark(&mut self, code: CrumbCode) -> Result<(), Error> {
        self.write(true, code)
    }

    /// Bottom-of-pipe write of `code` into the finished word.
    pub fn finish(&mut self, code: CrumbCode) -> Result<(), Error> {
        self.write(false, code)
    }

    pub const fn pair(self) -> Result<CrumbPair, Error> {
        if !matches!(self.phase, CrumbPhase::Armed) {
            return Err(Error::Unarmed);
        }
        Ok(CrumbPair {
            reached: self.reached,
            finished: self.finished,
        })
    }

    fn write(&mut self, reached: bool, code: CrumbCode) -> Result<(), Error> {
        if self.phase != CrumbPhase::Armed {
            return Err(Error::Unarmed);
        }
        if reached {
            self.reached = code;
        } else {
            self.finished = code;
        }
        Ok(())
    }
}
