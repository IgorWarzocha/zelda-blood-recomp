//! Live `WaitSynchronization` membership, keyed by the object resolved at admission.
//!
//! A signal walks that bucket and the caller rechecks the live handle. A recycled
//! slot is a different object and must not steal the waiter.

use crate::handle::{EventEnd, HandleObject};
use crate::id::{EventId, ThreadId};
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum SyncObject {
    Thread(ThreadId),
    Event(EventId),
}

impl SyncObject {
    pub(crate) fn from_handle(object: HandleObject) -> Option<Self> {
        match object {
            HandleObject::Thread(id) => Some(Self::Thread(id)),
            HandleObject::Event {
                id,
                end: EventEnd::Readable,
            } => Some(Self::Event(id)),
            _ => None,
        }
    }
}

#[derive(Debug)]
struct Bucket {
    first: ThreadId,
    rest: Vec<ThreadId>,
}

#[derive(Debug, Default)]
pub(crate) struct SyncQueue {
    objects: HashMap<SyncObject, Bucket>,
    links: HashMap<ThreadId, Vec<SyncObject>>,
}

impl SyncQueue {
    pub(crate) fn insert(&mut self, id: ThreadId, objects: Vec<SyncObject>) {
        assert!(
            !self.links.contains_key(&id),
            "sync waiter already admitted"
        );
        self.links.insert(id, objects.clone());
        for object in objects {
            match self.objects.entry(object) {
                std::collections::hash_map::Entry::Vacant(entry) => {
                    entry.insert(Bucket {
                        first: id,
                        rest: Vec::new(),
                    });
                }
                std::collections::hash_map::Entry::Occupied(mut entry) => {
                    let bucket = entry.get_mut();
                    assert!(bucket.first != id && !bucket.rest.contains(&id));
                    bucket.rest.push(id);
                }
            }
        }
    }

    pub(crate) fn remove(&mut self, id: ThreadId) {
        let objects = self.links.remove(&id).expect("missing sync waiter");
        for object in objects {
            let mut entry = match self.objects.entry(object) {
                std::collections::hash_map::Entry::Occupied(entry) => entry,
                std::collections::hash_map::Entry::Vacant(_) => panic!("missing sync object"),
            };
            let bucket = entry.get_mut();
            if bucket.first == id {
                if let Some(next) = bucket.rest.pop() {
                    bucket.first = next;
                } else {
                    entry.remove();
                }
            } else {
                let index = bucket
                    .rest
                    .iter()
                    .position(|&other| other == id)
                    .expect("missing sync waiter in bucket");
                bucket.rest.swap_remove(index);
            }
        }
    }

    pub(crate) fn ids(&self, object: SyncObject) -> impl Iterator<Item = ThreadId> + '_ {
        self.objects
            .get(&object)
            .into_iter()
            .flat_map(|bucket| std::iter::once(bucket.first).chain(bucket.rest.iter().copied()))
    }
}
