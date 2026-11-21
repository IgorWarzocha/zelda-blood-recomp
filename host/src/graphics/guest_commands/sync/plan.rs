//! One admission cut owns each logical sync occurrence, including repeated
//! calls of a cached list. Preparing or dropping a suffix never publishes it.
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
    Fence(Reservation),
    Wait(Option<Issue>),
}

impl Entry {
    fn action(&self, point: &SyncPoint, kind: Kind) -> Result<&Action, BootFault> {
        if self.kind != kind || self.point.identity() != point.identity() {
            return Err(fault("NVN sync plan operation order mismatch"));
        }
        self.action.as_ref().map_err(Clone::clone)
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
                        Action::Fence(reservation)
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

    /// Qualify a whole native fragment before publishing any of its fences.
    /// The guest owner and metadata lease keep finalization out of the
    /// interval between this check and acceptance of the checked fragment.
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
            match entry.action(point, kind)? {
                Action::Fence(reservation) => reservation.check()?,
                Action::Wait(_) => point.check_live()?,
            }
        }
        Ok(())
    }

    /// Consume this only when the owning native prefix has passed admission.
    /// Publication cannot overwrite a later external fence's reserved order.
    pub fn fence(&mut self, point: &SyncPoint) -> Result<Issue, BootFault> {
        let Action::Fence(reservation) = self.next(point, Kind::Fence)? else {
            unreachable!()
        };
        let issue = reservation.publish()?;
        self.pending.pop_front();
        Ok(issue)
    }

    /// Use the admission-cut receipt, even if the public sync was fenced again
    /// while this prefix was being prepared.
    pub fn wait(&mut self, point: &SyncPoint) -> Result<Option<Issue>, BootFault> {
        let Action::Wait(issue) = self.next(point, Kind::Wait)? else {
            unreachable!()
        };
        point.check_live()?;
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
