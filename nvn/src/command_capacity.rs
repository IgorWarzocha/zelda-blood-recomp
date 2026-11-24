//! Host transport bounds. None is a guest-visible allocation limit.
#[derive(Debug)]
pub struct CommandCapacity {
    pub launch_window: usize,
    pub entry_window: usize,
    pub source_operations: usize,
    pub ready_programs: usize,
    pub ready_prefixes: usize,
    pub(crate) group_fragments: usize,
    pub(crate) group_operations: usize,
    pub(crate) ordered_recordings: usize,
    pub(crate) publication_charge: u64,
}

impl CommandCapacity {
    pub const fn current() -> &'static Self {
        &Self {
            launch_window: 256,
            entry_window: 1024,
            source_operations: 256,
            ready_programs: 1024,
            ready_prefixes: 2048,
            group_fragments: 64,
            group_operations: 256,
            ordered_recordings: 16,
            publication_charge: 512 << 20,
        }
    }
}
