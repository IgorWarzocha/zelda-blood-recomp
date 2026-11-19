use super::super::{Job, Kind, ReplayEpoch, Scheduler, writers::CpuPublication};
use crate::native::{present::Pending, replay::SubmittedPrefix};

pub(in crate::native::asynchronous) enum Origin {
    Partial {
        ticket: u64,
    },
    Finished {
        job: Box<Job>,
        presentation: Option<Pending>,
    },
    Cpu {
        access: u64,
        publication: CpuPublication,
    },
}

impl Origin {
    pub(super) fn presentation(&self) -> Option<Pending> {
        match self {
            Self::Finished { presentation, .. } => *presentation,
            _ => None,
        }
    }
    pub(super) fn is_cpu(&self) -> bool {
        matches!(self, Self::Cpu { .. })
    }
    pub(super) fn finishes_job(&self) -> bool {
        matches!(self, Self::Finished { .. })
    }
}

pub(in crate::native::asynchronous) struct SubmittedReplay {
    pub(super) epoch: ReplayEpoch,
    pub(super) prefix: SubmittedPrefix,
    pub(super) origin: Origin,
    pub(super) retained_bytes: u64,
}

impl SubmittedReplay {
    pub(in crate::native::asynchronous) fn is_present(&self) -> bool {
        matches!(&self.origin, Origin::Finished {job, ..} if matches!(job.kind, Kind::Present(_)))
    }
    pub(super) fn ticket(&self) -> u64 {
        match &self.origin {
            Origin::Partial { ticket } => *ticket,
            Origin::Finished { job, .. } => job.ticket,
            Origin::Cpu { .. } => self.epoch.0,
        }
    }
}

impl Scheduler {
    pub(in crate::native::asynchronous) fn enqueue_receipt(
        &mut self,
        epoch: ReplayEpoch,
        origin: Origin,
        prefix: SubmittedPrefix,
    ) {
        let retained_bytes = prefix
            .effects
            .publications
            .iter()
            .map(|p| p.retained_bytes())
            .chain(prefix.effects.faults.iter().map(|f| f.retained_bytes()))
            .fold(0, u64::saturating_add);
        self.submitted_bytes = self.submitted_bytes.saturating_add(retained_bytes);
        self.submitted.push_back(SubmittedReplay {
            epoch,
            prefix,
            origin,
            retained_bytes,
        });
    }
}
