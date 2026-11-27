//! Immutable sync-only call structure. Admission visits no draws, bindings,
//! native command arrays or cached variants while reserving sync instances.
use super::{List, Part};
use crate::graphics::guest_commands::{
    BootFault, Point,
    sync::{Kind, SyncPoint},
};
use std::sync::Arc;

#[derive(Clone)]
pub(super) struct Sequence(Option<Arc<[Entry]>>);

enum Entry {
    Fence(SyncPoint),
    Wait(SyncPoint),
    Call(Arc<[Entry]>),
}

#[derive(Default)]
pub(super) struct Builder(Vec<Entry>);

impl Builder {
    pub(super) fn append(&mut self, part: &Part) {
        self.0.extend(match part {
            Part::Point(Point::Fence(point)) => Some(Entry::Fence(point.clone())),
            Part::Point(Point::Wait(point)) => Some(Entry::Wait(point.clone())),
            Part::Call { list, .. } => list.syncs.0.clone().map(Entry::Call),
            _ => None,
        });
    }

    pub(super) fn finish(self) -> Sequence {
        Sequence((!self.0.is_empty()).then(|| self.0.into()))
    }
}

impl List {
    pub(in crate::graphics::guest_commands) fn visit_syncs(
        &self,
        visit: &mut impl FnMut(Kind, &SyncPoint) -> Result<(), BootFault>,
    ) -> Result<(), BootFault> {
        let Some(sequence) = &self.syncs.0 else {
            return Ok(());
        };
        let mut levels = vec![sequence.iter()];
        while let Some(parts) = levels.last_mut() {
            match parts.next() {
                Some(Entry::Fence(point)) => visit(Kind::Fence, point)?,
                Some(Entry::Wait(point)) => visit(Kind::Wait, point)?,
                Some(Entry::Call(sequence)) => levels.push(sequence.iter()),
                None => {
                    levels.pop();
                }
            }
        }
        Ok(())
    }
}
