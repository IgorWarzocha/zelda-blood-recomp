//! Immutable command products contain no guest pointers or backend loans.
mod commands;
pub use commands::{Draw, Launch, Tape};
mod ranges;
pub use ranges::Readers;

/// Retain a linked table's static slots. Only mutable slots have instructions;
/// order remains the declaration order, including across a retry.
#[derive(Default)]
pub struct Relocations {
    active: Vec<Slot>,
    width: usize,
}

#[derive(Clone, Copy)]
pub struct Slot {
    pub index: usize,
    pub group: usize,
    pub element: usize,
}

impl Relocations {
    pub fn declare(&mut self, group: usize, element: usize, live: bool) {
        if live {
            self.active.push(Slot {
                index: self.width,
                group,
                element,
            });
        }
        self.width += 1;
    }

    pub fn slots(&self) -> &[Slot] {
        &self.active
    }
    pub fn width(&self) -> usize {
        self.width
    }
}
