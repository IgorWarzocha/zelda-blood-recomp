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


#[cfg(test)]
mod tests {
    use super::super::code::{CrumbCode, CrumbKind};
    use super::*;
    use crate::Error;

    #[test]
    fn reached_and_finished_stay_apart_until_each_write_lands() {
        let submit = CrumbCode::new(CrumbKind::Submit, 3).unwrap();
        let work = CrumbCode::new(CrumbKind::Work, 9).unwrap();
        let mut crumbs = Breadcrumbs::unarmed();
        assert_eq!(crumbs.mark(submit), Err(Error::Unarmed));
        assert_eq!(crumbs.finish(submit), Err(Error::Unarmed));
        assert_eq!(crumbs.pair(), Err(Error::Unarmed));

        crumbs.arm();
        let empty = crumbs.pair().unwrap();
        assert_eq!(empty.reached.word(), 0);
        assert_eq!(empty.finished.word(), 0);
        assert_eq!(empty.reached.to_string(), "nothing yet");

        crumbs.mark(submit).unwrap();
        crumbs.arm();
        let marked = crumbs.pair().unwrap();
        assert_eq!(marked.reached, submit);
        assert_eq!(marked.finished.word(), 0);

        crumbs.finish(submit).unwrap();
        crumbs.mark(work).unwrap();
        let bracket = crumbs.pair().unwrap();
        assert_eq!(bracket.reached, work);
        assert_eq!(bracket.finished, submit);

        crumbs.release();
        assert_eq!(crumbs.phase(), CrumbPhase::Unarmed);
        assert_eq!(crumbs.pair(), Err(Error::Unarmed));
        crumbs.arm();
        assert_eq!(crumbs.pair().unwrap().reached.word(), 0);
        assert_eq!(crumbs.pair().unwrap().finished.word(), 0);
    }
}
