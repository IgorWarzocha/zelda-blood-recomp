//! Cache entries belong to every descriptor generation they used. Revocation
//! detaches the cache's product, never any clone held by a command consumer.
use super::{DescriptorWitness, receipt::Qualification};
use smallvec::SmallVec;
use std::sync::{
    Arc, Mutex, OnceLock, Weak,
    atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
};
mod scope {
    //! The immutable admitted book owns local reuse. Its last reader revokes only
    //! that local eligibility; it never renews an original registration generation.
    use super::super::{Book, GenerationStamp};
    use super::*;

    static NEXT_SCOPE_ID: AtomicU64 = AtomicU64::new(1);

    pub(in crate::graphics) struct Scope {
        id: u64,
        book: Arc<Book>,
        mapping: GenerationStamp,
        index: Arc<Index>,
    }

    impl Scope {
        pub(in crate::graphics::guest_memory) fn new(
            book: Arc<Book>,
            mapping: GenerationStamp,
        ) -> Self {
            Self {
                id: NEXT_SCOPE_ID.fetch_add(1, Ordering::Relaxed),
                book,
                mapping,
                index: Arc::default(),
            }
        }

        pub(super) fn id(&self) -> u64 {
            self.id
        }

        pub(in crate::graphics::guest_memory) fn same_mapping(
            &self,
            mapping: &GenerationStamp,
        ) -> bool {
            self.mapping.number == mapping.number
                && Weak::ptr_eq(&self.mapping.index, &mapping.index)
        }

        fn key(&self) -> usize {
            self as *const Self as usize
        }

        pub(super) fn qualifies(&self, qualifications: &[Qualification]) -> bool {
            qualifications
                .iter()
                .all(|proof| proof.current(&self.book, &self.mapping))
        }

        pub(in crate::graphics) fn qualifies_witnesses(
            &self,
            witnesses: &[DescriptorWitness],
        ) -> bool {
            witnesses
                .iter()
                .all(|witness| witness.current(&self.book, &self.mapping))
        }

        pub(super) fn admit<T: Send + 'static>(
            &self,
            slot: &Arc<Slot<T>>,
            state: &mut Stored<T>,
        ) -> bool {
            let key = self.key();
            if state.scopes.iter().any(|(at, _)| *at == key) {
                return true;
            }
            if !self.qualifies(&slot.qualifications) {
                return false;
            }
            self.admit_qualified(slot, state)
        }

        pub(super) fn admit_qualified<T: Send + 'static>(
            &self,
            slot: &Arc<Slot<T>>,
            state: &mut Stored<T>,
        ) -> bool {
            let key = self.key();
            let subscriber = Arc::downgrade(&(slot.clone() as Arc<dyn Revoke>));
            let mut index = self.index.entries.lock().unwrap();
            let Some(entries) = index.as_mut() else {
                return false;
            };
            let token = entries.insert(subscriber);
            let capacity = state.scopes.capacity();
            state.scopes.push((
                key,
                Subscription {
                    index: Arc::downgrade(&self.index),
                    token,
                },
            ));
            if state.scopes.capacity() != capacity {
                slot.publish_metadata(state);
            }
            true
        }
    }

    impl Drop for Scope {
        fn drop(&mut self) {
            self.index.retire(Some(self.key()));
        }
    }
}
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

impl Stamp {
    pub(in crate::graphics::guest_memory) fn current(&self) -> bool {
        self.index
            .upgrade()
            .is_some_and(|index| !index.revoked.load(Ordering::Acquire))
    }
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

    pub fn index_ptr(&self) -> Option<*const Index> {
        self.index.get().map(Arc::as_ptr)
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

#[derive(Default)]
struct Subscribers {
    slots: Vec<Option<Weak<dyn Revoke>>>,
    free: Vec<u32>,
    live: usize,
}

impl Subscribers {
    #[inline]
    fn insert(&mut self, value: Weak<dyn Revoke>) -> usize {
        self.live += 1;
        if let Some(idx) = self.free.pop() {
            let idx = idx as usize;
            debug_assert!(self.slots[idx].is_none());
            self.slots[idx] = Some(value);
            return idx;
        }
        let idx = self.slots.len();
        self.slots.push(Some(value));
        idx
    }

    #[inline]
    fn remove(&mut self, token: usize) {
        if let Some(slot) = self.slots.get_mut(token)
            && slot.take().is_some()
        {
            self.live -= 1;
            if self.live == 0 {
                self.slots.clear();
                self.free.clear();
            } else if let Ok(idx) = u32::try_from(token) {
                self.free.push(idx);
            }
        }
    }
}

pub(in crate::graphics::guest_memory) struct Index {
    revoked: AtomicBool,
    entries: Mutex<Option<Subscribers>>,
}

impl Default for Index {
    fn default() -> Self {
        Self {
            revoked: AtomicBool::new(false),
            entries: Mutex::new(Some(Subscribers::default())),
        }
    }
}

impl Index {
    fn revoke(&self) {
        self.retire(None);
    }

    fn retire(&self, scope: Option<usize>) {
        // A recorder thread can briefly hold an index while unregistering a
        // dropped list. Retire synchronously, not on the last Arc release.
        let Some(entries) = ({
            let mut guard = self.entries.lock().unwrap();
            let taken = guard.take();
            if taken.is_some() {
                self.revoked.store(true, Ordering::Release);
            }
            taken
        }) else {
            return;
        };
        let count = entries.live;
        let mut retired: Vec<Box<dyn Send>> = Vec::new();
        for slot in entries.slots.into_iter().flatten() {
            if let Some(slot) = slot.upgrade() {
                let item = match scope {
                    Some(key) => slot.close_scope(key),
                    None => slot.revoke(),
                };
                if let Some(item) = item {
                    retired.push(item);
                }
            }
        }
        if !retired.is_empty() {
            crate::graphics::guest_commands::offload_drop(retired);
        }
        if scope.is_none() && count != 0 {
            platform::frame_trace::event(
                "nvn_descriptor_cache_revoke",
                format_args!("products={count}"),
            );
        }
    }
}

trait Revoke: Send + Sync {
    fn revoke(&self) -> Option<Box<dyn Send>>;
    fn close_scope(&self, key: usize) -> Option<Box<dyn Send>>;
}

struct Subscription {
    index: Weak<Index>,
    token: usize,
}

impl Drop for Subscription {
    fn drop(&mut self) {
        if let Some(index) = self.index.upgrade()
            && !index.revoked.load(Ordering::Acquire)
            && let Ok(mut guard) = index.entries.lock()
            && let Some(entries) = guard.as_mut()
        {
            entries.remove(self.token);
        }
    }
}

struct Slot<T> {
    qualifications: Box<[Qualification]>,
    qualified_scope: AtomicU64,
    live: AtomicBool,
    metadata_bytes: AtomicUsize,
    state: Mutex<Stored<T>>,
}

struct Stored<T> {
    live: bool,
    scopes: SmallVec<[(usize, Subscription); 1]>,
    binding_capacity: usize,
    product: Option<(T, Vec<Subscription>)>,
}

impl<T> Slot<T> {
    fn publish_metadata(&self, state: &Stored<T>) {
        use std::mem::{align_of, size_of};
        let arc_header = (2 * size_of::<usize>()).next_multiple_of(align_of::<Self>());
        let bytes = arc_header
            .saturating_add(size_of::<Self>())
            .saturating_add(
                self.qualifications
                    .len()
                    .saturating_mul(size_of::<Qualification>()),
            )
            .saturating_add(if state.scopes.spilled() {
                state
                    .scopes
                    .capacity()
                    .saturating_mul(size_of::<(usize, Subscription)>())
            } else {
                0
            })
            .saturating_add(
                state
                    .binding_capacity
                    .saturating_mul(size_of::<Subscription>()),
            );
        self.metadata_bytes.store(bytes, Ordering::Relaxed);
    }
}

impl<T: Send + 'static> Revoke for Slot<T> {
    fn revoke(&self) -> Option<Box<dyn Send>> {
        if !self.live.swap(false, Ordering::AcqRel) {
            return None;
        }
        let retired = {
            let mut state = self.state.lock().unwrap();
            self.qualified_scope.store(0, Ordering::Release);
            state.live = false;
            if state.scopes.is_empty() {
                state.binding_capacity = 0;
                self.publish_metadata(&state);
                state.product.take()
            } else {
                None
            }
        };
        retired.map(|item| Box::new(item) as Box<dyn Send>)
    }

    fn close_scope(&self, key: usize) -> Option<Box<dyn Send>> {
        let (retired, subscription) = {
            let mut state = self.state.lock().unwrap();
            let subscription = state
                .scopes
                .iter()
                .position(|(at, _)| *at == key)
                .map(|at| state.scopes.swap_remove(at).1);
            let retired = if !state.live && state.scopes.is_empty() {
                state.binding_capacity = 0;
                self.publish_metadata(&state);
                state.product.take()
            } else {
                None
            };
            (retired, subscription)
        };
        drop(subscription);
        retired.map(|item| Box::new(item) as Box<dyn Send>)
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
            qualified_scope: AtomicU64::new(scope.id()),
            live: AtomicBool::new(true),
            metadata_bytes: AtomicUsize::new(0),
            state: Mutex::new(Stored {
                live: true,
                scopes: SmallVec::new(),
                binding_capacity: 0,
                product: None,
            }),
        });
        let subscriber = Arc::downgrade(&(slot.clone() as Arc<dyn Revoke>));
        let mut publication = slot.state.lock().unwrap();
        if !scope.admit_qualified(&slot, &mut publication) {
            return Self(Product::Retired);
        }
        let mut links = Vec::with_capacity(witnesses.len());
        let mut subscribed: SmallVec<[*const Index; 16]> = SmallVec::new();
        for witness in witnesses {
            if witness.indices[0].is_none() {
                return Self(Product::Retired);
            }
            for index in witness.indices.iter().flatten() {
                let ptr = index.as_ptr();
                if subscribed.contains(&ptr) {
                    continue;
                }
                subscribed.push(ptr);
                let Some(owner) = index.upgrade() else {
                    publication.live = false;
                    continue;
                };
                if owner.revoked.load(Ordering::Acquire) {
                    publication.live = false;
                    continue;
                }
                let mut state = owner.entries.lock().unwrap();
                let Some(entries) = state.as_mut() else {
                    publication.live = false;
                    continue;
                };
                let token = entries.insert(subscriber.clone());
                links.push(Subscription {
                    index: index.clone(),
                    token,
                });
            }
        }
        if !publication.live {
            slot.live.store(false, Ordering::Release);
        }
        publication.binding_capacity = links.capacity();
        slot.publish_metadata(&publication);
        publication.product = Some((product, links));
        drop(publication);
        Self(Product::Tracked(slot))
    }

    /// Owned cache cell, qualification array and subscription capacities.
    /// Excludes the product graph, shared revocation indices and allocator
    /// size-class overhead. A hit reads the published size without locking.
    pub fn retained_metadata_bytes(&self) -> usize {
        match &self.0 {
            Product::Tracked(slot) => slot.metadata_bytes.load(Ordering::Relaxed),
            Product::Independent(_) | Product::Retired => 0,
        }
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

    /// Check whether a retained entry is still current under `scope` without
    /// cloning the cached payload.
    pub(in crate::graphics) fn is_current(&self, scope: &Scope) -> bool {
        match &self.0 {
            Product::Independent(_) => true,
            Product::Tracked(slot) => {
                if slot.qualified_scope.load(Ordering::Acquire) == scope.id() {
                    let state = slot.state.lock().unwrap();
                    return state.product.is_some()
                        && (state.live || scope.qualifies(&slot.qualifications));
                }
                if !scope.qualifies(&slot.qualifications) {
                    return false;
                }
                let state = slot.state.lock().unwrap();
                if state.live {
                    slot.qualified_scope.store(scope.id(), Ordering::Release);
                }
                state.product.is_some()
            }
            Product::Retired => false,
        }
    }

    /// A compile-only projection can inspect a product under the same immutable
    /// book without subscribing it to a new execution scope.
    pub(in crate::graphics) fn clone_for_metadata(&self, scope: &Scope) -> Option<T>
    where
        T: Clone,
    {
        match &self.0 {
            Product::Independent(product) => Some(product.clone()),
            Product::Tracked(slot) => {
                if slot.qualified_scope.load(Ordering::Acquire) == scope.id() {
                    let state = slot.state.lock().unwrap();
                    if state.live || scope.qualifies(&slot.qualifications) {
                        return state.product.as_ref().map(|(product, _)| product.clone());
                    }
                    return None;
                }
                if !scope.qualifies(&slot.qualifications) {
                    return None;
                }
                let state = slot.state.lock().unwrap();
                if state.live {
                    slot.qualified_scope.store(scope.id(), Ordering::Release);
                }
                state.product.as_ref().map(|(product, _)| product.clone())
            }
            _ => None,
        }
    }

    pub fn clone_in_scope(&mut self, scope: &Scope) -> Option<T>
    where
        T: Clone,
    {
        match &mut self.0 {
            Product::Independent(product) => Some(product.clone()),
            Product::Tracked(slot) => {
                let mut state = slot.state.lock().unwrap();
                if state.product.is_none() || !scope.admit(slot, &mut state) {
                    return None;
                }
                state.product.as_ref().map(|(product, _)| product.clone())
            }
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
