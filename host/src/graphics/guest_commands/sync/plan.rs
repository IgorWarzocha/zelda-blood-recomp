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
    Bound(SyncAction),
}

pub(in crate::graphics::guest_commands) enum SyncAction {
    Fence(Issue),
    Wait(Option<Issue>),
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
                        issue.map(|issue| Action::Bound(SyncAction::Wait(issue)))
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
                Ok(Action::FenceReserved(reservation)) => Some(
                    reservation
                        .publish()
                        .map(|issue| Action::Bound(SyncAction::Fence(issue))),
                ),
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

    /// Bind the entire native fragment before consuming accepted occurrences.
    /// Public sync retirement/replacement does not revoke an accepted Issue.
    /// Pending logical Issues do not imply any physical work has completed.
    pub fn bind<'a>(
        &mut self,
        points: impl Iterator<Item = &'a Point>,
        ready: &mut VecDeque<SyncAction>,
    ) -> Result<(), BootFault> {
        let mut count = 0;
        let mut pending = self.pending.iter();
        for point in points {
            let (kind, point) = match point {
                Point::Fence(point) => (Kind::Fence, point),
                Point::Wait(point) => (Kind::Wait, point),
                _ => unreachable!("sealed span sync position"),
            };
            let entry = pending
                .next()
                .ok_or_else(|| fault("NVN sync plan has no remaining operation"))?;
            if entry.kind != kind || entry.point.identity() != point.identity() {
                return Err(fault("NVN sync plan operation order mismatch"));
            }
            match entry.action.as_ref().map_err(Clone::clone)? {
                Action::Bound(_) => count += 1,
                Action::FenceReserved(_) => {
                    return Err(fault("NVN sync plan consumed before acceptance"));
                }
            }
        }
        ready.extend(self.pending.drain(..count).map(|entry| match entry.action {
            Ok(Action::Bound(action)) => action,
            _ => unreachable!("validated sync occurrence"),
        }));
        Ok(())
    }

    pub fn is_empty(&self) -> bool {
        self.pending.is_empty()
    }
}
