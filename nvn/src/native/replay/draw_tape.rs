//! Immutable cursor declarations built alongside packet capture, off the
//! renderer owner. Rows do not claim authority to any resource.
use crate::{
    record::Body,
    recording::{Commands, PreparationAction},
};
use std::ops::Range;

const LAUNCHES: usize = 12;
const COMMANDS: usize = 64;
const GROUPS: usize = 4096;

#[derive(Default)]
pub(in crate::native) struct DrawTape {
    groups: Vec<Range<usize>>,
}

impl DrawTape {
    pub(in crate::native) fn declare(commands: &Commands) -> Self {
        let mut tape = Self::default();
        let mut group = 0..0;
        let mut draws = 0;
        for (start, action) in commands.actions() {
            let PreparationAction::Consumer { cursor, .. } = action else {
                continue;
            };
            let cursor = start + cursor;
            if !commands.get(cursor).is_some_and(Self::direct) {
                continue;
            }
            if draws != 0 && cursor < group.end {
                continue;
            }
            if draws == LAUNCHES || cursor.saturating_sub(group.start) >= COMMANDS {
                if draws >= 2 {
                    tape.groups.push(group.clone());
                    if tape.groups.len() == GROUPS {
                        return tape;
                    }
                }
                draws = 0;
            }
            if draws == 0 {
                group = cursor..cursor + 1;
            } else {
                group.end = cursor + 1;
            }
            draws += 1;
        }
        if draws >= 2 {
            tape.groups.push(group);
        }
        tape
    }

    pub(in crate::native) fn group(&self, cursor: usize) -> Option<usize> {
        let at = self.groups.partition_point(|group| group.end <= cursor);
        self.groups
            .get(at)
            .filter(|group| group.contains(&cursor))?;
        Some(at)
    }

    pub(in crate::native) fn retained_bytes(&self) -> usize {
        self.groups.capacity() * std::mem::size_of::<Range<usize>>()
    }

    pub(super) fn direct(body: &Body) -> bool {
        matches!(body, Body::Draw(_) | Body::DrawIdx(_))
    }
}
