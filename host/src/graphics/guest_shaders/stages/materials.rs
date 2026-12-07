//! Exact material selections outlive the per-draw packet and its mutable roots.
use super::*;
use std::collections::BTreeMap;

mod retention;
mod retired {
    //! Exact cache-product drops release accounting without scanning live entries.
    //! The mailbox owns only scalar keys and weak identities, never resources.
    use super::{Key, resident::Material};
    use std::{
        mem::size_of,
        sync::{
            Arc, Mutex, Weak,
            atomic::{AtomicBool, AtomicUsize, Ordering},
        },
    };

    pub(super) struct Product {
        pub key: Weak<Key>,
        pub material: Weak<Material>,
    }

    #[derive(Default)]
    struct Mailbox {
        products: Mutex<Vec<Product>>,
        capacity: AtomicUsize,
        pending: AtomicBool,
    }

    #[derive(Default)]
    pub(super) struct Inbox(Arc<Mailbox>);

    pub(super) struct Token {
        key: Weak<Key>,
        material: Weak<Material>,
        inbox: Weak<Mailbox>,
    }

    impl Drop for Token {
        fn drop(&mut self) {
            let Some(inbox) = self.inbox.upgrade() else {
                return;
            };
            let mut products = inbox.products.lock().unwrap();
            products.push(Product {
                key: self.key.clone(),
                material: self.material.clone(),
            });
            inbox.capacity.store(products.capacity(), Ordering::Relaxed);
            inbox.pending.store(true, Ordering::Release);
        }
    }

    impl Inbox {
        pub(super) fn watch(&self, key: &Arc<Key>, material: &Arc<Material>) -> Token {
            Token {
                key: Arc::downgrade(key),
                material: Arc::downgrade(material),
                inbox: Arc::downgrade(&self.0),
            }
        }

        pub(super) fn has_pending(&self) -> bool {
            self.0.pending.load(Ordering::Acquire)
        }

        pub(super) fn drain_into(&self, empty: &mut Vec<Product>) {
            if !self.0.pending.load(Ordering::Acquire) {
                return;
            }
            let mut products = self.0.products.lock().unwrap();
            self.0.pending.store(false, Ordering::Relaxed);
            std::mem::swap(&mut *products, empty);
            self.0
                .capacity
                .store(products.capacity(), Ordering::Relaxed);
        }

        pub(super) fn retained_bytes(&self) -> usize {
            size_of::<Mailbox>()
                + 2 * size_of::<usize>()
                + self.0.capacity.load(Ordering::Relaxed) * size_of::<Product>()
        }
    }
}
use retention::{Charge, Retention};

pub(super) struct Key {
    pub source: [u8; 32],
    pub directories: [u64; 2],
    pub words: Arc<[Option<u32>]>,
    pub null_descriptor: bool,
    hash: u64,
}

impl Key {
    pub(super) fn new_with_words_hash(
        source: [u8; 32],
        directories: [u64; 2],
        words: Arc<[Option<u32>]>,
        words_hash: u64,
        null_descriptor: bool,
    ) -> Self {
        use std::hash::Hasher;
        let mut h = FastHash::default();
        h.write(&source);
        h.write_u64(directories[0]);
        h.write_u64(directories[1]);
        h.write_u64(u64::from(null_descriptor));
        h.write_u64(words_hash);
        Self {
            source,
            directories,
            words,
            null_descriptor,
            hash: h.finish(),
        }
    }

    #[inline]
    fn shard(&self) -> usize {
        ((self.hash ^ (self.hash >> 16)) as usize) & (SHARDS - 1)
    }

    fn retained_bytes(&self) -> usize {
        // Key and selector slice each retain an Arc allocation.
        std::mem::size_of::<Self>()
            + 4 * std::mem::size_of::<usize>()
            + std::mem::size_of_val(self.words.as_ref())
    }
}

impl PartialEq for Key {
    #[inline]
    fn eq(&self, other: &Self) -> bool {
        self.hash == other.hash
            && self.null_descriptor == other.null_descriptor
            && self.directories == other.directories
            && self.source == other.source
            && (Arc::ptr_eq(&self.words, &other.words) || self.words == other.words)
    }
}

impl Eq for Key {}

impl std::hash::Hash for Key {
    #[inline]
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        state.write_u64(self.hash);
    }
}

pub(super) struct WideTemplate {
    pub scaffold: crate::graphics::guest_shaders::descriptors::WideScaffold,
    pub qualify: Option<Arc<resident::QualificationPlan>>,
    pub stable_witnesses: Arc<[DescriptorWitness]>,
    pub class_mask: u16,
}

pub(super) struct BuiltSelection {
    pub material: resident::Material,
    pub witnesses: Vec<DescriptorWitness>,
    pub class_witnesses: Option<smallvec::SmallVec<[DescriptorWitness; 4]>>,
    pub wide_template: Option<Arc<WideTemplate>>,
}

struct Entry {
    material: DescriptorCached<Selected>,
    charge: Charge,
    position: u64,
    uses_wide_template: bool,
}

pub(super) struct Selected {
    product: Arc<Product>,
    exact: bool,
    // Only the cached copy owns this token. Issued packets own their resources
    // independently and cannot extend optional cache accounting.
    _retirement: Option<retired::Token>,
}

pub(super) struct Product {
    pub cache_key: Arc<Key>,
    pub material: Arc<resident::Material>,
    pub witnesses: Arc<[DescriptorWitness]>,
    charged_revision: std::sync::atomic::AtomicUsize,
    referenced: std::sync::atomic::AtomicBool,
}

impl Product {
    #[inline]
    pub(super) fn touch(&self) {
        use std::sync::atomic::Ordering::Relaxed;
        if !self.referenced.load(Relaxed) {
            self.referenced.store(true, Relaxed);
        }
    }
}

impl std::ops::Deref for Selected {
    type Target = Product;

    fn deref(&self) -> &Product {
        &self.product
    }
}

impl Selected {
    pub(super) fn loan(product: Arc<Product>) -> Self {
        Self {
            product,
            exact: false,
            _retirement: None,
        }
    }

    pub(super) fn nominate(&self) -> std::sync::Weak<Product> {
        Arc::downgrade(&self.product)
    }

    pub(super) fn charge_current(&self) -> bool {
        self.charged_revision
            .load(std::sync::atomic::Ordering::Relaxed)
            == self.material.metadata_revision()
    }

    fn charged(&self, revision: usize) {
        self.charged_revision
            .store(revision, std::sync::atomic::Ordering::Relaxed);
    }
}

impl Clone for Selected {
    fn clone(&self) -> Self {
        Self {
            product: self.product.clone(),
            exact: self.exact,
            _retirement: None,
        }
    }
}

#[derive(Default)]
struct FastHash(u64);
impl std::hash::Hasher for FastHash {
    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        let mut chunks = bytes.chunks_exact(8);
        for chunk in &mut chunks {
            let v = u64::from_ne_bytes(chunk.try_into().unwrap());
            self.0 = (self.0 ^ v).wrapping_mul(0x517c_c1b7_2722_0a95);
        }
        for &b in chunks.remainder() {
            self.0 = (self.0 ^ u64::from(b)).wrapping_mul(0x517c_c1b7_2722_0a95);
        }
    }
    #[inline]
    fn write_u64(&mut self, i: u64) {
        self.0 = (self.0 ^ i).wrapping_mul(0x517c_c1b7_2722_0a95);
    }
    #[inline]
    fn write_u32(&mut self, i: u32) {
        self.write_u64(u64::from(i));
    }
    #[inline]
    fn write_usize(&mut self, i: usize) {
        self.write_u64(i as u64);
    }
    #[inline]
    fn finish(&self) -> u64 {
        self.0 ^ (self.0 >> 32)
    }
}
type FastMap<K, V> = HashMap<K, V, std::hash::BuildHasherDefault<FastHash>>;

const SHARDS: usize = 32;
// Byte bounds affect optional ownership only, never required realization.
// Keep the retained material working set bounded so evicted materials release
// their `HeapPlan` snapshots and upload-arena pages during exploration.
const MAX_ENTRIES: usize = 8192;
const SHARD_MAX_ENTRIES: usize = MAX_ENTRIES / SHARDS;
const SHARD_METADATA_BYTES: usize = retention::METADATA_BYTES / SHARDS;
// Upload-arena backing slabs are shared across all shards and freed via
// stale-witness sweeps; keep per-shard storage cap large enough that shared
// arena slabs never cause live Forest material thrashing.
const SHARD_STORAGE_BYTES: u64 = retention::STORAGE_BYTES;

const THREAD_SELECTION_SETS: usize = 512;
const THREAD_SELECTION_WAYS: usize = 4;
const THREAD_SELECTION_LEN: usize = THREAD_SELECTION_SETS * THREAD_SELECTION_WAYS;

struct ThreadSelectionEntry {
    selections_ptr: usize,
    hash: u64,
    product: std::sync::Weak<Product>,
    scope: std::sync::Weak<DescriptorScope>,
    exact: bool,
}

struct ThreadSelections {
    entries: Vec<Option<ThreadSelectionEntry>>,
}

impl ThreadSelections {
    const fn new() -> Self {
        Self {
            entries: Vec::new(),
        }
    }

    #[inline]
    fn ensure_init(&mut self) {
        if self.entries.is_empty() {
            self.entries.resize_with(THREAD_SELECTION_LEN, || None);
        }
    }
}

thread_local! {
    static THREAD_SELECTIONS: std::cell::RefCell<ThreadSelections> =
        const { std::cell::RefCell::new(ThreadSelections::new()) };
}

fn try_thread_selection(
    selections_ptr: usize,
    key: &Key,
    scope: &Arc<DescriptorScope>,
) -> Option<Selected> {
    let base = ((key.hash as usize) & (THREAD_SELECTION_SETS - 1)) * THREAD_SELECTION_WAYS;
    let scope_ptr = Arc::as_ptr(scope);
    THREAD_SELECTIONS.with(|cell| {
        let mut cache = cell.borrow_mut();
        if cache.entries.is_empty() {
            return None;
        }
        for way in 0..THREAD_SELECTION_WAYS {
            let idx = base + way;
            let mut clear = false;
            if let Some(entry) = &mut cache.entries[idx]
                && entry.hash == key.hash
                && entry.selections_ptr == selections_ptr
            {
                if let Some(product) = entry.product.upgrade() {
                    if *product.cache_key == *key {
                        let valid =
                            if product.witnesses.is_empty() || entry.scope.as_ptr() == scope_ptr {
                                true
                            } else if scope.qualifies_witnesses(&product.witnesses) {
                                entry.scope = Arc::downgrade(scope);
                                true
                            } else {
                                clear = true;
                                false
                            };
                        if valid {
                            let exact = entry.exact;
                            if way != 0 {
                                cache.entries.swap(base, idx);
                            }
                            product.touch();
                            return Some(Selected {
                                product,
                                exact,
                                _retirement: None,
                            });
                        }
                    }
                } else {
                    clear = true;
                }
            }
            if clear {
                cache.entries[idx] = None;
            }
        }
        None
    })
}

fn remember_thread_selection(
    selections_ptr: usize,
    hash: u64,
    selected: &Selected,
    scope: &Arc<DescriptorScope>,
) {
    let base = ((hash as usize) & (THREAD_SELECTION_SETS - 1)) * THREAD_SELECTION_WAYS;
    let fresh = ThreadSelectionEntry {
        selections_ptr,
        hash,
        product: Arc::downgrade(&selected.product),
        scope: Arc::downgrade(scope),
        exact: selected.exact,
    };
    THREAD_SELECTIONS.with(|cell| {
        let mut cache = cell.borrow_mut();
        cache.ensure_init();
        for way in 0..THREAD_SELECTION_WAYS {
            let idx = base + way;
            if let Some(entry) = &cache.entries[idx]
                && entry.product.as_ptr() == fresh.product.as_ptr()
                && entry.selections_ptr == selections_ptr
            {
                cache.entries[idx] = Some(fresh);
                if way != 0 {
                    cache.entries.swap(base, idx);
                }
                return;
            }
        }
        if let Some(dead) = (0..THREAD_SELECTION_WAYS).find(|&way| {
            cache.entries[base + way]
                .as_ref()
                .is_none_or(|e| e.product.strong_count() == 0)
        }) {
            cache.entries[base + dead] = Some(fresh);
            if dead != 0 {
                cache.entries.swap(base, base + dead);
            }
        } else {
            cache.entries[base..base + THREAD_SELECTION_WAYS].rotate_right(1);
            cache.entries[base] = Some(fresh);
        }
    });
}

#[derive(Default)]
struct Shard {
    entries: FastMap<Arc<Key>, Entry>,
    wide_templates: FastMap<Arc<Key>, DescriptorCached<Arc<WideTemplate>>>,
    order: BTreeMap<u64, Arc<Key>>,
    next_position: u64,
    retained: Retention,
    retirements: retired::Inbox,
    retired: Vec<retired::Product>,
    hits: std::sync::atomic::AtomicU64,
    builds: u64,
    built_rows: u64,
    slot_receipts: u64,
    directory_receipts: u64,
    exact_hits: std::sync::atomic::AtomicU64,
    directory_hits: std::sync::atomic::AtomicU64,
    maintenance_ticks: u64,
}

pub(super) struct Selections {
    shards: Box<[std::sync::RwLock<Shard>; SHARDS]>,
    tls_hits: std::sync::atomic::AtomicU64,
    tls_exact_hits: std::sync::atomic::AtomicU64,
    tls_directory_hits: std::sync::atomic::AtomicU64,
}

impl Default for Selections {
    fn default() -> Self {
        Self {
            shards: Box::new(std::array::from_fn(|_| {
                std::sync::RwLock::new(Shard::default())
            })),
            tls_hits: std::sync::atomic::AtomicU64::new(0),
            tls_exact_hits: std::sync::atomic::AtomicU64::new(0),
            tls_directory_hits: std::sync::atomic::AtomicU64::new(0),
        }
    }
}

impl Selections {
    pub fn select(
        &self,
        key: Key,
        scope: &Arc<DescriptorScope>,
        try_refresh: impl FnOnce(&WideTemplate) -> Result<Option<BuiltSelection>, BootFault>,
        build: impl FnOnce(&[Option<u32>]) -> Result<BuiltSelection, BootFault>,
    ) -> Result<Selected, BootFault> {
        use std::sync::atomic::Ordering::Relaxed;
        let self_ptr = self as *const Self as usize;
        let key_hash = key.hash;
        if let Some(hit) = try_thread_selection(self_ptr, &key, scope) {
            if platform::frame_trace::configured() {
                self.tls_hits.fetch_add(1, Relaxed);
                if !hit.witnesses.is_empty() {
                    if hit.exact {
                        self.tls_exact_hits.fetch_add(1, Relaxed);
                    } else {
                        self.tls_directory_hits.fetch_add(1, Relaxed);
                    }
                }
            }
            return Ok(hit);
        }
        let shard_lock = &self.shards[key.shard()];
        let wide_template = {
            let shard = shard_lock.read().unwrap();
            if let Some(entry) = shard.entries.get(&key)
                && (!entry.uses_wide_template
                    || shard
                        .wide_templates
                        .get(&key)
                        .is_some_and(|t| t.is_current(scope)))
                && let Some(hit) = entry.material.clone_for_metadata(scope)
            {
                hit.touch();
                if platform::frame_trace::configured() {
                    shard.hits.fetch_add(1, Relaxed);
                    if !hit.witnesses.is_empty() {
                        if hit.exact {
                            shard.exact_hits.fetch_add(1, Relaxed);
                        } else {
                            shard.directory_hits.fetch_add(1, Relaxed);
                        }
                    }
                }
                drop(shard);
                remember_thread_selection(self_ptr, key_hash, &hit, scope);
                return Ok(hit);
            }
            shard
                .wide_templates
                .get(&key)
                .and_then(|t| t.clone_for_metadata(scope))
        };
        // Build outside the shard lock so concurrent draws on other shards
        // or the same shard never stall on descriptor selection.
        let built = if let Some(template) = wide_template.as_deref() {
            if let Some(refreshed) = try_refresh(template)? {
                refreshed
            } else {
                build(&key.words)?
            }
        } else {
            build(&key.words)?
        };
        let BuiltSelection {
            material,
            witnesses,
            class_witnesses,
            wide_template: new_template,
        } = built;
        let exact = witnesses.iter().all(|witness| {
            matches!(
                witness.identity(),
                crate::graphics::guest_memory::DescriptorIdentity::Slot { .. }
                    | crate::graphics::guest_memory::DescriptorIdentity::SlotBucket { .. }
            )
        });
        let material = Arc::new(material);
        let descriptors = &material.descriptors;
        let rows = descriptors
            .images
            .iter()
            .map(|g| g.elements.len())
            .sum::<usize>()
            + descriptors
                .samplers
                .as_ref()
                .map_or(0, |(_, rows)| rows.entries.len());

        let mut dropped = Vec::new();
        {
            let mut shard = shard_lock.write().unwrap();
            let template_current = shard
                .wide_templates
                .get(&key)
                .is_some_and(|t| t.is_current(scope));
            if let Some(entry) = shard.entries.get_mut(&key)
                && (!entry.uses_wide_template || template_current)
                && let Some(hit) = entry.material.clone_in_scope(scope)
            {
                hit.touch();
                if platform::frame_trace::configured() {
                    shard.hits.fetch_add(1, Relaxed);
                    if !hit.witnesses.is_empty() {
                        if hit.exact {
                            shard.exact_hits.fetch_add(1, Relaxed);
                        } else {
                            shard.directory_hits.fetch_add(1, Relaxed);
                        }
                    }
                }
                drop(shard);
                remember_thread_selection(self_ptr, key_hash, &hit, scope);
                return Ok(hit);
            }
            if exact {
                shard.slot_receipts += witnesses.len() as u64;
            } else {
                shard.directory_receipts += witnesses.len() as u64;
            }
            let (key, position) = match shard.entries.get_key_value(&key) {
                Some((key, entry)) => (key.clone(), Some(entry.position)),
                None => match shard.wide_templates.get_key_value(&key) {
                    Some((key, _)) => (key.clone(), None),
                    None => (Arc::new(key), None),
                },
            };
            if let Some(template) = new_template {
                let cached_template =
                    DescriptorCached::new(template.clone(), &*template.stable_witnesses, scope);
                shard.wide_templates.insert(key.clone(), cached_template);
            }
            shard.builds += 1;
            shard.built_rows += rows as u64;
            let selected = Selected {
                product: Arc::new(Product {
                    cache_key: key.clone(),
                    material,
                    witnesses: witnesses.into(),
                    charged_revision: Default::default(),
                    referenced: std::sync::atomic::AtomicBool::new(true),
                }),
                exact,
                _retirement: None,
            };
            let mut cached = selected.clone();
            cached._retirement = Some(shard.retirements.watch(&key, &selected.material));
            let (cached, uses_wide_template) = if let Some(ref cw) = class_witnesses
                && shard
                    .wide_templates
                    .get(&key)
                    .is_some_and(|t| t.is_current(scope))
            {
                (DescriptorCached::new(cached, cw.as_slice(), scope), true)
            } else {
                (
                    DescriptorCached::new(cached, &*selected.witnesses, scope),
                    false,
                )
            };
            let charge = Charge::from_material(
                &selected.material,
                &key,
                selected.witnesses.len(),
                cached.retained_metadata_bytes(),
            );
            selected.charged(charge.revision);
            if charge.oversized_for(SHARD_METADATA_BYTES, SHARD_STORAGE_BYTES) {
                // An oversized material still executes, without cache ownership.
                return Ok(selected);
            }
            let entry = Entry {
                material: cached,
                charge,
                position: position.unwrap_or_else(|| shard.place(key.clone())),
                uses_wide_template,
            };
            if shard.entries.is_empty() {
                shard.entries.reserve(64);
            }
            shard.retained.retain(&entry.charge);
            if let Some(revoked) = shard.entries.insert(key, entry) {
                shard.retained.release(&revoked.charge);
                dropped.push(revoked.material);
            }
            shard.maintenance_ticks = shard.maintenance_ticks.wrapping_add(1);
            let sweep_stale = shard.maintenance_ticks.is_multiple_of(4096);
            if sweep_stale
                || shard.entries.len() > SHARD_MAX_ENTRIES
                || shard.wide_templates.len() > SHARD_MAX_ENTRIES
            {
                shard.trim(scope, &mut dropped, sweep_stale);
            }
            drop(shard);
            remember_thread_selection(self_ptr, key_hash, &selected, scope);
            if !dropped.is_empty() {
                crate::graphics::guest_commands::offload_drop(dropped);
            }
            return Ok(selected);
        }
    }

    pub fn maintain_retention(&self) {
        for shard_lock in self.shards.iter() {
            let needs = {
                let shard = shard_lock.read().unwrap();
                shard.retirements.has_pending()
            };
            if needs {
                shard_lock.write().unwrap().release_retired();
            }
        }
    }

    pub fn totals(&self) -> (u64, u64, u64) {
        use std::sync::atomic::Ordering::Relaxed;
        let (mut hits, mut builds, mut rows) = (self.tls_hits.load(Relaxed), 0, 0);
        for shard_lock in self.shards.iter() {
            let shard = shard_lock.read().unwrap();
            hits += shard.hits.load(Relaxed);
            builds += shard.builds;
            rows += shard.built_rows;
        }
        (hits, builds, rows)
    }

    pub fn receipt_totals(&self) -> (u64, u64, u64, u64) {
        use std::sync::atomic::Ordering::Relaxed;
        let (mut slot, mut dir, mut exact, mut dir_hits) = (
            0,
            0,
            self.tls_exact_hits.load(Relaxed),
            self.tls_directory_hits.load(Relaxed),
        );
        for shard_lock in self.shards.iter() {
            let shard = shard_lock.read().unwrap();
            slot += shard.slot_receipts;
            dir += shard.directory_receipts;
            exact += shard.exact_hits.load(Relaxed);
            dir_hits += shard.directory_hits.load(Relaxed);
        }
        (slot, dir, exact, dir_hits)
    }

    // Shared catalogue publication and per-material lazy allocations advance
    // this cheap revision. Unchanged recipes need no allocation walk.
    pub fn finish(
        &self,
        key: &Arc<Key>,
        material: &Arc<resident::Material>,
        scope: &DescriptorScope,
    ) {
        let mut dropped = Vec::new();
        {
            let shard_lock = &self.shards[key.shard()];
            let mut shard = shard_lock.write().unwrap();
            shard.finish(key, material, scope, &mut dropped);
        }
        if !dropped.is_empty() {
            crate::graphics::guest_commands::offload_drop(dropped);
        }
    }
}

impl Shard {
    fn place(&mut self, key: Arc<Key>) -> u64 {
        let position = self.next_position;
        self.next_position = position.checked_add(1).expect("material clock exhausted");
        self.order.insert(position, key);
        position
    }

    // Descriptor revocation drops the cache-owned Selected independently of
    // in-flight packet clones. Remove the dead entry from both indexes.
    fn release_retired(&mut self) {
        self.retirements.drain_into(&mut self.retired);
        for retired in self.retired.drain(..) {
            let Some(key) = retired.key.upgrade() else {
                continue;
            };
            let std::collections::hash_map::Entry::Occupied(entry) = self.entries.entry(key) else {
                continue;
            };
            if entry.get().charge.owner.as_ptr() != retired.material.as_ptr() {
                continue;
            }
            let entry = entry.remove();
            self.order.remove(&entry.position);
            self.retained.release(&entry.charge);
        }
    }

    fn finish(
        &mut self,
        key: &Arc<Key>,
        material: &Arc<resident::Material>,
        scope: &DescriptorScope,
        dropped: &mut Vec<DescriptorCached<Selected>>,
    ) {
        let Some(entry) = self.entries.get_mut(key) else {
            return;
        };
        if entry.charge.owner.as_ptr() != Arc::as_ptr(material)
            || entry.charge.revision == material.metadata_revision()
        {
            return;
        }
        // Revocation may already have dropped this cell's product. Accounting
        // does not restore it or grant execution under another admitted book.
        if entry.material.inspect_retained(|_| ()).is_none() {
            return;
        }
        let charge = Charge::from_material(
            material,
            key,
            entry.charge.witnesses,
            entry.material.retained_metadata_bytes(),
        );
        entry
            .material
            .inspect_retained(|selected| selected.charged(charge.revision));
        // Preserve shared/page reference counts throughout replacement, so
        // refresh is not misreported as an externally retained eviction.
        self.retained.retain(&charge);
        self.retained.release(&entry.charge);
        entry.charge = charge;
        self.maintenance_ticks = self.maintenance_ticks.wrapping_add(1);
        let sweep_stale = self.maintenance_ticks.is_multiple_of(4096);
        if sweep_stale || self.over_budget() {
            self.trim(scope, dropped, sweep_stale);
        }
    }

    fn byte_totals(&self) -> [usize; 3] {
        let index =
            2 * self.entries.capacity() * (size_of::<(Arc<Key>, Entry)>() + size_of::<usize>())
                + nvn::metadata::tree::<u64, Arc<Key>>(self.order.len())
                + self.retained.index_bytes()
                + self.retirements.retained_bytes()
                + self.retired.capacity() * size_of::<retired::Product>();
        let [private, shared] = self.retained.byte_parts();
        [private, shared, index]
    }

    fn over_budget(&self) -> bool {
        self.entries.len() > SHARD_MAX_ENTRIES
            || self.byte_totals().into_iter().sum::<usize>() > SHARD_METADATA_BYTES
            || self.retained.storage_bytes() > SHARD_STORAGE_BYTES
    }

    fn trim(
        &mut self,
        scope: &DescriptorScope,
        dropped: &mut Vec<DescriptorCached<Selected>>,
        sweep_stale: bool,
    ) {
        self.release_retired();
        if sweep_stale || self.wide_templates.len() > SHARD_MAX_ENTRIES {
            self.wide_templates.retain(|_, t| t.is_current(scope));
            if self.wide_templates.len() > SHARD_MAX_ENTRIES {
                let entries = &self.entries;
                self.wide_templates.retain(|k, _| entries.contains_key(k));
                if self.wide_templates.len() > SHARD_MAX_ENTRIES {
                    self.wide_templates.clear();
                }
            }
        }
        if sweep_stale {
            // Periodically drop entries whose descriptor witnesses were already
            // revoked by pool updates without subscribing live entries to `scope`
            // or re-hashing every key from `self.order`.
            let mut stale = Vec::new();
            for (key, entry) in &self.entries {
                let current = entry.material.is_current(scope)
                    && (!entry.uses_wide_template
                        || self
                            .wide_templates
                            .get(key)
                            .is_some_and(|t| t.is_current(scope)));
                if !current {
                    stale.push((entry.position, key.clone()));
                }
            }
            for (pos, key) in stale {
                self.order.remove(&pos);
                if let Some(entry) = self.entries.remove(&key) {
                    self.retained.release(&entry.charge);
                    dropped.push(entry.material);
                }
            }
        }
        while self.over_budget() {
            let Some((_, key)) = self.order.pop_first() else {
                // Empty indexes must not preserve a former peak allocation.
                self.entries.shrink_to_fit();
                self.retained.shrink_empty();
                break;
            };
            let entry = self
                .entries
                .get_mut(&key)
                .expect("retained selection index");
            let keep = entry
                .material
                .inspect_retained(|selected| {
                    selected
                        .referenced
                        .swap(false, std::sync::atomic::Ordering::Relaxed)
                })
                .unwrap_or(false)
                && entry.material.is_current(scope)
                && (!entry.uses_wide_template
                    || self
                        .wide_templates
                        .get(&key)
                        .is_some_and(|t| t.is_current(scope)));
            self.retained
                .refresh_cached(&mut entry.charge, entry.material.retained_metadata_bytes());
            if keep {
                let position = self.next_position;
                self.next_position = position.checked_add(1).expect("material clock exhausted");
                entry.position = position;
                self.order.insert(position, key);
            } else {
                let entry = self.entries.remove(&key).unwrap();
                self.retained.release(&entry.charge);
                dropped.push(entry.material);
            }
        }
    }
}
