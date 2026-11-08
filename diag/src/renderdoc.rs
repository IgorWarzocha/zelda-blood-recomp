//! RenderDoc frame brackets from `runtime/rdoc.c`.
//!
//! A plan names up to 64 presented frames. Capture of frame N opens after frame
//! N-1 is presented and closes after frame N is presented. Loading RenderDoc
//! and starting a capture are not wired.

use crate::{Error, PresentFrame};

pub const MAX_FRAMES: usize = 64;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum Phase {
    Idle,
    /// Capture of this present is open.
    Capturing(PresentFrame),
}

/// Frames whose presents should be bracketed.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct Plan {
    frames: [PresentFrame; MAX_FRAMES],
    len: u8,
}

impl Plan {
    pub const fn new(frames: &[PresentFrame]) -> Option<Self> {
        let len = frames.len();
        if len == 0 || len > MAX_FRAMES {
            return None;
        }
        let mut stored = [PresentFrame::new(0); MAX_FRAMES];
        let mut i = 0;
        while i < len {
            stored[i] = frames[i];
            i += 1;
        }
        Some(Self {
            frames: stored,
            len: len as u8,
        })
    }

    pub const fn len(self) -> usize {
        self.len as usize
    }

    pub const fn frame(self, index: usize) -> Option<PresentFrame> {
        if index >= self.len as usize {
            None
        } else {
            Some(self.frames[index])
        }
    }
}

/// Idle session for a plan. `after_present` does not open or close a capture yet.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct Session {
    phase: Phase,
    plan: Plan,
}

impl Session {
    pub const fn idle(plan: Plan) -> Self {
        Self {
            phase: Phase::Idle,
            plan,
        }
    }

    pub const fn phase(self) -> Phase {
        self.phase
    }

    pub const fn plan(self) -> Plan {
        self.plan
    }

    pub const fn after_present(self, presented: PresentFrame) -> Result<Self, Error> {
        let _presented = (self.phase, self.plan, presented);
        Err(Error::Unimplemented)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plan_holds_one_to_sixty_four_frames_in_order() {
        assert!(Plan::new(&[]).is_none());
        let one = Plan::new(&[PresentFrame::new(3)]).unwrap();
        assert_eq!(one.len(), 1);
        assert_eq!(one.frame(0).unwrap().get(), 3);
        assert!(one.frame(1).is_none());

        let mut frames = [PresentFrame::new(0); MAX_FRAMES];
        let mut i = 0;
        while i < MAX_FRAMES {
            frames[i] = PresentFrame::new(i as u64 + 1);
            i += 1;
        }
        let full = Plan::new(&frames).unwrap();
        assert_eq!(full.len(), MAX_FRAMES);
        assert_eq!(full.frame(63).unwrap().get(), 64);
        assert!(Plan::new(&[PresentFrame::new(1); MAX_FRAMES + 1]).is_none());
    }
}
