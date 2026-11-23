//! Original queue positions and their externally observable logical ends.
use super::{Batch, Issue};
use crate::graphics::native_window::PresentJob;
use std::sync::Arc;

pub(in crate::graphics::guest_commands) enum Work {
    Batch(Batch),
    Wait {
        source: Issue,
        end: Issue,
    },
    Present {
        job: Option<Box<PresentJob>>,
        end: Issue,
    },
    Preparing(Arc<super::super::queue::Reservation>),
}

impl Work {
    pub fn end(&self) -> &Issue {
        match self {
            Self::Batch(batch) => &batch.end,
            Self::Wait { end, .. } | Self::Present { end, .. } => end,
            Self::Preparing(reservation) => &reservation.end,
        }
    }
}
