//! One admission cut owns each logical sync occurrence, including repeated
//! calls of a cached list. Accepted fences expose pending Issues immediately;
//! only their original queue points bind physical completion.
use super::{BootFault, Issue, Kind, SyncPoint, fault, point::Reservation};
use crate::graphics::guest_commands::{Point, list::List};
use std::{
    collections::{HashMap, VecDeque},
    sync::Arc,
};

pub(in crate::graphics::guest_commands) struct SyncPlan {
    pending: VecDeque<Entry>,
}

struct Entry {
    point: SyncPoint,
    kind: Kind,
    action: Result<Action, BootFault>,
}

enum Action {
    FenceReserved(Reservation),
    Fence(Issue),
    Wait(Option<Issue>),
}

impl Entry {
    fn action(&self, point: &SyncPoint, kind: Kind) -> Result<&Action, BootFault> {
        if self.kind != kind || self.point.identity() != point.identity() {
            return Err(fault("NVN sync plan operation order mismatch"));
        }
        let action = self.action.as_ref().map_err(Clone::clone)?;
        if matches!(action, Action::FenceReserved(_)) {
            return Err(fault("NVN sync plan consumed before acceptance"));
        }
        Ok(action)
    }
}

impl SyncPlan {
    /// Called under the authoritative guest owner before preparation detaches.
    pub fn capture(lists: &[Arc<List>]) -> Result<Self, BootFault> {
        let mut pending = VecDeque::new();
        let mut latest = HashMap::new();
        for list in lists {
            list.visit_syncs(&mut |kind, point| {
                let action = match kind {
                    Kind::Fence => point.reserve().map(|reservation| {
                        latest.insert(point.identity(), reservation.issue());
                        Action::FenceReserved(reservation)
                    }),
                    Kind::Wait => {
                        let issue = match latest.get(&point.identity()) {
                            Some(issue) => point.check_live().map(|()| Some(issue.clone())),
                            None => point.issue(),
                        };
                        issue.map(Action::Wait)
                    }
                };
                // A later invalid sync cannot veto an earlier useful native
                // prefix. Its failure stays at this logical occurrence.
                pending.push_back(Entry {
                    point: point.clone(),
                    kind,
                    action,
                });
                Ok(())
            })?;
        }
        Ok(Self { pending })
    }

    /// Called only after the producer reservation is in its queue, while the
    /// authoritative guest owner still excludes SDK observers. Publication
    /// exposes the exact pending Issue, never a physical completion receipt.
    pub fn accept(&mut self) {
        for entry in &mut self.pending {
            let accepted = match &entry.action {
                Ok(Action::FenceReserved(reservation)) => {
                    Some(reservation.publish().map(Action::Fence))
                }
                _ => None,
            };
            // The accepted Issue is the sole authority from this cut on.
            // Keep failure at its original occurrence; never revisit the
            // public sync object after its logical action was accepted.
            if let Some(accepted) = accepted {
                entry.action = accepted;
            }
        }
    }

    /// Qualify the entire native fragment against its accepted occurrences.
    /// Public sync retirement/replacement does not revoke an accepted Issue.
    /// Pending logical Issues do not imply any physical work has completed.
    pub fn check<'a>(&self, points: impl Iterator<Item = &'a Point>) -> Result<(), BootFault> {
        let mut pending = self.pending.iter();
        for point in points {
            let (kind, point) = match point {
                Point::Fence(point) => (Kind::Fence, point),
                Point::Wait(point) => (Kind::Wait, point),
                _ => continue,
            };
            let entry = pending
                .next()
                .ok_or_else(|| fault("NVN sync plan has no remaining operation"))?;
            entry.action(point, kind)?;
        }
        Ok(())
    }

    /// Consume only the admitted Issue after the native prefix qualifies.
    /// Acceptance already published the logical fence. Do not write it again
    /// or observe the current public sync at a later preparation boundary.
    pub fn fence(&mut self, point: &SyncPoint) -> Result<Issue, BootFault> {
        let Action::Fence(issue) = self.next(point, Kind::Fence)? else {
            unreachable!()
        };
        let issue = issue.clone();
        self.pending.pop_front();
        Ok(issue)
    }

    /// Use the admission-cut receipt, even if the public sync was fenced again
    /// while this prefix was being prepared.
    pub fn wait(&mut self, point: &SyncPoint) -> Result<Option<Issue>, BootFault> {
        let Action::Wait(issue) = self.next(point, Kind::Wait)? else {
            unreachable!()
        };
        let issue = issue.clone();
        self.pending.pop_front();
        Ok(issue)
    }

    pub fn is_empty(&self) -> bool {
        self.pending.is_empty()
    }

    fn next(&self, point: &SyncPoint, kind: Kind) -> Result<&Action, BootFault> {
        let entry = self
            .pending
            .front()
            .ok_or_else(|| fault("NVN sync plan has no remaining operation"))?;
        entry.action(point, kind)
    }
}
