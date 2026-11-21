//! Cache entries belong to every descriptor generation they used. Revocation
//! detaches the cache's product, never any clone held by a command consumer.
use super::DescriptorWitness;
use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex, OnceLock, Weak},
};

#[derive(Default)]
pub(in crate::graphics::guest_memory) struct Generation {
    number: u64,
    index: OnceLock<Arc<Index>>,
}

impl Generation {
    pub fn number(&self) -> u64 {
        self.number
    }

    pub fn advance(&mut self, number: u64) {
        if self.number != number {
            self.number = number;
            self.revoke();
        }
    }

    pub fn witness(&self) -> Weak<Index> {
        Arc::downgrade(self.index.get_or_init(Default::default))
    }

    fn revoke(&mut self) {
        if let Some(index) = self.index.take() {
            index.revoke();
        }
    }
}

impl Drop for Generation {
    fn drop(&mut self) {
        self.revoke();
    }
}

type Subscribers = HashMap<usize, Weak<dyn Revoke>>;

pub(in crate::graphics::guest_memory) struct Index(Mutex<Option<Subscribers>>);

impl Default for Index {
    fn default() -> Self {
        Self(Mutex::new(Some(Subscribers::new())))
    }
}

impl Index {
    fn revoke(&self) {
        // A recorder thread can briefly hold an index while unregistering a
        // dropped list. Retire synchronously, not on the last Arc release.
        let Some(entries) = self.0.lock().unwrap().take() else {
            return;
        };
        for slot in entries.values() {
            if let Some(slot) = slot.upgrade() {
                slot.revoke();
            }
        }
        if !entries.is_empty() {
            platform::frame_trace::event(
                "nvn_descriptor_cache_revoke",
                format_args!("products={}", entries.len()),
            );
        }
    }
}

trait Revoke: Send + Sync {
    fn revoke(&self);
}

struct Subscription {
    index: Weak<Index>,
    id: usize,
}

impl Drop for Subscription {
    fn drop(&mut self) {
        if let Some(index) = self.index.upgrade() {
            if let Some(entries) = &mut *index.0.lock().unwrap() {
                entries.remove(&self.id);
            }
        }
    }
}

struct Slot<T>(Mutex<Option<(T, Vec<Subscription>)>>);

impl<T: Send> Revoke for Slot<T> {
    fn revoke(&self) {
        // Unsubscribe from all other generations as soon as one retires.
        let retired = self.0.lock().unwrap().take();
        drop(retired);
    }
}

pub(in crate::graphics) struct Cached<T>(Product<T>);

enum Product<T> {
    Independent(T),
    Tracked(Arc<Slot<T>>),
    Retired,
}

impl<T: Send + 'static> Cached<T> {
    // Device realization and generation changes both run under GuestDevice's
    // lock; index upgrades here only span insertion, not native consumption.
    pub fn new<'a>(product: T, witnesses: impl IntoIterator<Item = &'a DescriptorWitness>) -> Self {
        let mut witnesses = witnesses.into_iter().peekable();
        if witnesses.peek().is_none() {
            return Self(Product::Independent(product));
        }
        let slot = Arc::new(Slot(Mutex::new(None)));
        let id = Arc::as_ptr(&slot) as usize;
        let subscriber = Arc::downgrade(&(slot.clone() as Arc<dyn Revoke>));
        let mut links: Vec<Subscription> = Vec::new();
        let mut subscribed = HashSet::new();
        for witness in witnesses {
            if witness.indices[0].is_none() {
                return Self(Product::Retired);
            }
            for index in witness.indices.iter().flatten() {
                if !subscribed.insert(index.as_ptr()) {
                    continue;
                }
                let Some(owner) = index.upgrade() else {
                    return Self(Product::Retired);
                };
                let mut state = owner.0.lock().unwrap();
                let Some(entries) = state.as_mut() else {
                    return Self(Product::Retired);
                };
                entries.insert(id, subscriber.clone());
                links.push(Subscription {
                    index: index.clone(),
                    id,
                });
            }
        }
        *slot.0.lock().unwrap() = Some((product, links));
        Self(Product::Tracked(slot))
    }

    pub fn with_mut<R>(&mut self, use_product: impl FnOnce(&mut T) -> R) -> Option<R> {
        match &mut self.0 {
            Product::Independent(product) => Some(use_product(product)),
            Product::Tracked(slot) => slot
                .0
                .lock()
                .unwrap()
                .as_mut()
                .map(|(product, _)| use_product(product)),
            Product::Retired => None,
        }
    }
}
