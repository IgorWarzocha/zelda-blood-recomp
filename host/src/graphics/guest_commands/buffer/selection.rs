//! One current SDK recorder per host thread, qualified by its original book.
//! Weak identities retain neither the registry contents nor a recording graph.
use super::RecorderOwner;
use crate::graphics::guest_commands::Recorders;
use std::{
    cell::RefCell,
    sync::{Arc, Mutex, Weak},
};

struct Current {
    book: Weak<Mutex<Recorders>>,
    address: u64,
    recorder: Weak<RecorderOwner>,
}

thread_local! {
    static CURRENT: RefCell<Option<Current>> = const { RefCell::new(None) };
}

pub(in crate::graphics) fn cached_recorder(
    book: &Arc<Mutex<Recorders>>,
    address: u64,
) -> Option<Arc<RecorderOwner>> {
    CURRENT.with(|current| {
        let current = current.borrow();
        let current = current.as_ref()?;
        // The weak book identity keeps its allocation from being reused, even
        // after all registry values have gone. An equal address is insufficient.
        if current.address != address || current.book.as_ptr() != Arc::as_ptr(book) {
            return None;
        }
        let recorder = current.recorder.upgrade()?;
        recorder.registered().then_some(recorder)
    })
}

pub(in crate::graphics) fn retain_recorder(
    book: &Arc<Mutex<Recorders>>,
    address: u64,
    recorder: &Arc<RecorderOwner>,
) {
    CURRENT.with(|current| {
        *current.borrow_mut() = Some(Current {
            book: Arc::downgrade(book),
            address,
            recorder: Arc::downgrade(recorder),
        });
    });
}
