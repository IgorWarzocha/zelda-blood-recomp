//! Exact pending deadlines, with one retained timer per live guest thread.
use crate::ThreadId;
use std::collections::{BTreeSet, HashMap};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Kind {
    Wait,
    Sleep,
}

#[derive(Debug, Default)]
pub(crate) struct Timers {
    waits: BTreeSet<(u64, u64)>,
    sleeps: BTreeSet<(u64, u64)>,
    armed: HashMap<ThreadId, (Kind, u64)>,
}

impl Timers {
    pub(crate) fn next_deadline(&self) -> u64 {
        self.waits.first().into_iter().chain(self.sleeps.first()).map(|&(ns, _)| ns).min().unwrap_or(u64::MAX)
    }

    pub(crate) fn arm(&mut self, id: ThreadId, kind: Kind, deadline: Option<u64>) {
        self.cancel(id);
        if let Some(deadline) = deadline {
            self.armed.insert(id, (kind, deadline));
            self.queue(kind).insert((deadline, id.raw()));
        }
    }

    pub(crate) fn cancel(&mut self, id: ThreadId) {
        if let Some((kind, deadline)) = self.armed.remove(&id) {
            assert!(
                self.queue(kind).remove(&(deadline, id.raw())),
                "live timer index"
            );
        }
    }

    pub(crate) fn take_due(&mut self, kind: Kind, now: u64) -> Vec<(ThreadId, u64)> {
        let mut due = Vec::new();
        while let Some((deadline, raw)) = self.queue(kind).first().copied() {
            if deadline > now {
                break;
            }
            let id = ThreadId::from_raw(raw);
            self.queue(kind).pop_first();
            assert_eq!(
                self.armed.remove(&id),
                Some((kind, deadline)),
                "timer owner"
            );
            due.push((id, deadline));
        }
        // The previous dense thread walk processed due entries in creation
        // order. Deadlines select membership, never a new scheduler ordering.
        due.sort_unstable_by_key(|(id, _)| id.raw());
        due
    }

    fn queue(&mut self, kind: Kind) -> &mut BTreeSet<(u64, u64)> {
        match kind {
            Kind::Wait => &mut self.waits,
            Kind::Sleep => &mut self.sleeps,
        }
    }
}
