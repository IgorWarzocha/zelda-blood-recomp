//! Cache entries belong to every descriptor generation they used. Revocation
//! detaches the cache's product, never any clone held by a command consumer.
use super::{DescriptorWitness, receipt::Qualification};
use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex, OnceLock, Weak},
};
mod scope;
pub(in crate::graphics) use scope::Scope;

#[derive(Default)]
pub(in crate::graphics::guest_memory) struct Generation {
    number: u64,
    index: OnceLock<Arc<Index>>,
}

#[derive(Clone)]
pub(in crate::graphics::guest_memory) struct Stamp {
    pub number: u64,
    pub index: Weak<Index>,
}

impl Generation {
    pub fn stamp(&self) -> Stamp {
        Stamp {
            number: self.number(),
            index: self.witness(),
        }
    }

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

    pub fn revoke_shared(&self) {
        // An admitted old slot may request its first witness after replacement.
        // Seal even a never-observed generation; leaving OnceLock empty would
        // let that late reader construct a fresh, incorrectly live index.
        self.index.get_or_init(Default::default).revoke();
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
        self.retire(None);
    }

    fn retire(&self, scope: Option<usize>) {
        // A recorder thread can briefly hold an index while unregistering a
        // dropped list. Retire synchronously, not on the last Arc release.
        let Some(entries) = self.0.lock().unwrap().take() else {
            return;
        };
        for slot in entries.values() {
            if let Some(slot) = slot.upgrade() {
                match scope {
                    Some(key) => slot.close_scope(key),
                    None => slot.revoke(),
                }
            }
        }
        if scope.is_none() && !entries.is_empty() {
            platform::frame_trace::event(
                "nvn_descriptor_cache_revoke",
                format_args!("products={}", entries.len()),
            );
        }
    }
}

trait Revoke: Send + Sync {
    fn revoke(&self);
    fn close_scope(&self, key: usize);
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

struct Slot<T> {
    qualifications: Box<[Qualification]>,
    state: Mutex<Stored<T>>,
}

struct Stored<T> {
    live: bool,
    scopes: HashMap<usize, Subscription>,
    product: Option<(T, Vec<Subscription>)>,
}

impl<T: Send> Revoke for Slot<T> {
    fn revoke(&self) {
        let retired = {
            let mut state = self.state.lock().unwrap();
            state.live = false;
            if state.scopes.is_empty() {
                state.product.take()
            } else {
                None
            }
        };
        drop(retired);
    }

    fn close_scope(&self, key: usize) {
        let (retired, subscription) = {
            let mut state = self.state.lock().unwrap();
            let subscription = state.scopes.remove(&key);
            let retired = if !state.live && state.scopes.is_empty() {
                state.product.take()
            } else {
                None
            };
            (retired, subscription)
        };
        drop(subscription);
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
    // Original generation indices control global reuse. Exact admitted-book
    // qualifications independently allow the unchanged view to finish its work.
    pub fn new<'a>(
        product: T,
        witnesses: impl IntoIterator<Item = &'a DescriptorWitness>,
        scope: &Scope,
    ) -> Self {
        let witnesses: Vec<_> = witnesses.into_iter().collect();
        if witnesses.is_empty() {
            return Self(Product::Independent(product));
        }
        let qualifications: Box<[_]> = witnesses.iter().map(|w| w.qualification()).collect();
        if !scope.qualifies(&qualifications) {
            return Self(Product::Retired);
        }
        let slot = Arc::new(Slot {
            qualifications,
            state: Mutex::new(Stored {
                live: true,
                scopes: HashMap::new(),
                product: None,
            }),
        });
        let id = Arc::as_ptr(&slot) as usize;
        let subscriber = Arc::downgrade(&(slot.clone() as Arc<dyn Revoke>));
        let mut publication = slot.state.lock().unwrap();
        if !scope.admit(&slot, &mut publication) {
            return Self(Product::Retired);
        }
        let mut links = Vec::new();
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
                    publication.live = false;
                    continue;
                };
                let mut state = owner.0.lock().unwrap();
                let Some(entries) = state.as_mut() else {
                    publication.live = false;
                    continue;
                };
                entries.insert(id, subscriber.clone());
                links.push(Subscription {
                    index: index.clone(),
                    id,
                });
            }
        }
        publication.product = Some((product, links));
        drop(publication);
        Self(Product::Tracked(slot))
    }

    /// Read-only accounting of retained storage, never execution permission.
    pub fn inspect_retained<R>(&self, inspect: impl FnOnce(&T) -> R) -> Option<R> {
        match &self.0 {
            Product::Independent(product) => Some(inspect(product)),
            Product::Tracked(slot) => slot
                .state
                .lock()
                .unwrap()
                .product
                .as_ref()
                .map(|(product, _)| inspect(product)),
            Product::Retired => None,
        }
    }

    pub fn with_scope<R>(
        &mut self,
        scope: &Scope,
        use_product: impl FnOnce(&mut T) -> R,
    ) -> Option<R> {
        match &mut self.0 {
            Product::Independent(product) => Some(use_product(product)),
            Product::Tracked(slot) => {
                let mut retained = {
                    let mut state = slot.state.lock().unwrap();
                    if state.product.is_none() || !scope.admit(slot, &mut state) {
                        return None;
                    }
                    state.product.take()?
                };
                // Never retain a cache mutex across a consumer that may acquire
                // GuestDevice. The caller's exact scope keeps this loan eligible
                // locally even when registration revokes future global reuse.
                let result = use_product(&mut retained.0);
                let mut state = slot.state.lock().unwrap();
                if state.live || !state.scopes.is_empty() {
                    state.product = Some(retained);
                } else {
                    drop(state);
                    drop(retained);
                }
                Some(result)
            }
            Product::Retired => None,
        }
    }
}
