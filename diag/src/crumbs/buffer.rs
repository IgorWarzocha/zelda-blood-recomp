//! Reached and finished marker words. This does not submit Vulkan marker commands.

use super::code::CrumbCode;
use crate::Error;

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
