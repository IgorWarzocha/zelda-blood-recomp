//! Original unavailable storage witnesses stay immutable after queue capture.
use super::*;

#[derive(Clone, Default)]
pub(in crate::native) struct StorageFailures {
    entries: std::sync::Arc<Vec<(Range, Error)>>,
}

impl StorageFailures {
    pub(in crate::native) fn same_capture(&self, other: &Self) -> bool {
        std::sync::Arc::ptr_eq(&self.entries, &other.entries)
    }

    pub(in crate::native::asynchronous) fn push(&mut self, range: Range, error: Error) {
        std::sync::Arc::make_mut(&mut self.entries).push((range, error));
    }

    pub(in crate::native) fn unavailable(&self, range: Range) -> bool {
        self.entries
            .iter()
            .any(|(missing, _)| matches(*missing, range))
    }

    pub(super) fn failure(&self, range: Range) -> Option<Error> {
        self.entries
            .iter()
            .find_map(|(missing, error)| matches(*missing, range).then(|| error.clone()))
    }
}

fn matches(missing: Range, range: Range) -> bool {
    missing.address == range.address
        && (range.size == 0 || missing.size == 0 || missing.size == range.size)
}
