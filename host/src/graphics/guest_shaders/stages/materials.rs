//! Exact material selections outlive the per-draw packet and its mutable roots.
use super::*;
use std::collections::BTreeMap;

mod diagnostics;
mod history;
mod keys;
mod retention;
mod retired;
use retention::{Charge, Retention};

// Legacy row units remain diagnostic only; retention uses allocation bytes.
const MIN_ROWS: usize = 32;

#[derive(Eq, Hash, PartialEq)]
pub(super) struct Key {
    pub source: [u8; 32],
    pub directories: [u64; 2],
    pub words: Arc<[Option<u32>]>,
    pub null_descriptor: bool,
}

impl Key {
    fn retained_bytes(&self) -> usize {
        // Key and selector slice each retain an Arc allocation.
        std::mem::size_of::<Self>()
            + 4 * std::mem::size_of::<usize>()
            + std::mem::size_of_val(self.words.as_ref())
    }
}

struct Entry {
    material: DescriptorCached<Selected>,
    charge: Charge,
    referenced: bool,
    exact: bool,
    position: u64,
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

#[derive(Default)]
pub(super) struct Selections {
    entries: FastMap<Arc<Key>, Entry>,
    order: BTreeMap<u64, Arc<Key>>,
    next_position: u64,
    retained: Retention,
    retirements: retired::Inbox,
    retired: Vec<retired::Product>,
    hits: u64,
    builds: u64,
    built_rows: u64,
    textured_hits: u64,
    textured_builds: u64,
    slot_receipts: u64,
    directory_receipts: u64,
    exact_hits: u64,
    directory_hits: u64,
    retention_totals: diagnostics::RetentionTotals,
    history: history::History,
    key_reasons: keys::Reasons,
    attempts: u64,
    maintenance_ticks: u64,
}

impl Selections {
    pub fn select(
        &mut self,
        key: Key,
        scope: &DescriptorScope,
        build: impl FnOnce(
            &[Option<u32>],
        ) -> Result<(resident::Material, Vec<DescriptorWitness>), BootFault>,
    ) -> Result<Selected, BootFault> {
        self.attempts += 1;
        self.key_reasons.request(&key);
        let mut key_missing = false;
        let hit = match self.entries.get_mut(&key) {
            Some(entry) => {
                let hit = entry.material.clone_in_scope(scope);
                if hit.is_none() {
                    if entry.exact {
                        self.retention_totals.slot_revoked += 1;
                    } else {
                        self.retention_totals.directory_revoked += 1;
                    }
                }
                hit.map(|hit| (entry, hit))
            }
            None => {
                key_missing = true;
                self.retention_totals.key_misses += 1;
                self.history.missing(&key, self.attempts);
                None
            }
        };
        if let Some((entry, hit)) = hit {
            entry.referenced = true;
            self.hits += 1;
            if !hit.witnesses.is_empty() {
                self.exact_hits += u64::from(hit.exact);
                self.directory_hits += u64::from(!hit.exact);
            }
            if !key.words.is_empty() {
                self.textured_hits += 1;
                if self.textured_hits.is_power_of_two() {
                    eprintln!(
                        "nvn: textured material selections reused={} built={}",
                        self.textured_hits, self.textured_builds
                    );
                }
            }
            return Ok(hit);
        }
        let (material, witnesses) = build(&key.words)?;
        let exact = witnesses.iter().all(|witness| {
            matches!(
                witness.identity(),
                crate::graphics::guest_memory::DescriptorIdentity::Slot { .. }
            )
        });
        if exact {
            self.slot_receipts += witnesses.len() as u64;
        } else {
            self.directory_receipts += witnesses.len() as u64;
        }
        let (key, position) = match self.entries.get_key_value(&key) {
            Some((key, entry)) => (key.clone(), Some(entry.position)),
            None => (Arc::new(key), None),
        };
        self.key_reasons.built(&key, key_missing);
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
        self.builds += 1;
        self.built_rows += rows as u64;
        self.textured_builds += u64::from(!key.words.is_empty());
        let selected = Selected {
            product: Arc::new(Product {
                cache_key: key.clone(),
                material,
                witnesses: witnesses.into(),
                charged_revision: Default::default(),
            }),
            exact,
            _retirement: None,
        };
        let mut cached = selected.clone();
        cached._retirement = Some(self.retirements.watch(&key, &selected.material));
        let cached = DescriptorCached::new(cached, &*selected.witnesses, scope);
        let charge = Charge::from_material(
            &selected.material,
            &key,
            selected.witnesses.len(),
            cached.retained_metadata_bytes(),
        );
        selected.charged(charge.revision);
        if charge.oversized() {
            // An oversized material still executes, without cache ownership.
            self.retention_totals.oversized += 1;
            return Ok(selected);
        }
        let entry = Entry {
            material: cached,
            charge,
            referenced: true,
            exact,
            position: position.unwrap_or_else(|| self.place(key.clone())),
        };
        self.retained.retain(&entry.charge);
        if let Some(revoked) = self.entries.insert(key, entry) {
            // Release product ownership before observing whether backing
            // storage remains live in another cache, allocator or pending job.
            drop(revoked.material);
            self.retained.release(&revoked.charge);
        }
        self.maintenance_ticks = self.maintenance_ticks.wrapping_add(1);
        if self.maintenance_ticks.is_multiple_of(64) || self.entries.len() > MAX_ENTRIES {
            self.trim(scope);
        }
        Ok(selected)
    }

    pub fn maintain_retention(&mut self) {
        self.release_retired();
    }

    pub fn retention_totals(&self) -> diagnostics::Snapshot<'_> {
        diagnostics::Snapshot {
            totals: &self.retention_totals,
            entries: self.entries.len(),
            rows: self.retained.rows(),
            breakdown: self.retained.breakdown(),
            bytes: self.byte_totals(),
            storage_bytes: self.retained.storage_bytes(),
            evicted_storage_live_bytes: self.retained.evicted_storage_live_bytes(),
            history: &self.history,
            key_reasons: &self.key_reasons,
        }
    }

    pub fn totals(&self) -> (u64, u64, u64) {
        (self.hits, self.builds, self.built_rows)
    }

    pub fn receipt_totals(&self) -> (u64, u64, u64, u64) {
        (
            self.slot_receipts,
            self.directory_receipts,
            self.exact_hits,
            self.directory_hits,
        )
    }
}

// Byte bounds affect optional ownership only, never required realization.
const MAX_ENTRIES: usize = 65536;

impl Selections {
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
            let [private, shared] = self.retained.byte_parts();
            let storage = self.retained.storage_bytes();
            self.retained.release(&entry.charge);
            self.retention_totals.released_products += 1;
            let [after_private, after_shared] = self.retained.byte_parts();
            self.retention_totals.released_metadata_bytes +=
                (private + shared - after_private - after_shared) as u64;
            self.retention_totals.released_storage_bytes +=
                storage.saturating_sub(self.retained.storage_bytes());
        }
    }

    // Shared catalogue publication and per-material lazy allocations advance
    // this cheap revision. Unchanged recipes need no allocation walk.
    pub fn finish(
        &mut self,
        key: &Arc<Key>,
        material: &Arc<resident::Material>,
        scope: &DescriptorScope,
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
        if self.maintenance_ticks.is_multiple_of(64) || self.over_budget() {
            self.trim(scope);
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
        self.entries.len() > MAX_ENTRIES
            || self.byte_totals().into_iter().sum::<usize>() > retention::METADATA_BYTES
            || self.retained.storage_bytes() > retention::STORAGE_BYTES
    }

    fn trim(&mut self, scope: &DescriptorScope) {
        self.release_retired();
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
            let keep = std::mem::take(&mut entry.referenced)
                && entry.material.with_scope(scope, |_| ()).is_some();
            // A second chance can admit this exact scope too. Include any
            // resulting subscription capacity before the next budget check.
            self.retained
                .refresh_cached(&mut entry.charge, entry.material.retained_metadata_bytes());
            if keep {
                let position = self.next_position;
                self.next_position = position.checked_add(1).expect("material clock exhausted");
                entry.position = position;
                self.order.insert(position, key);
            } else {
                let entry = self.entries.remove(&key).unwrap();
                drop(entry.material);
                self.retained.release(&entry.charge);
                self.history.evicted(key, self.attempts);
                self.retention_totals.evictions += 1;
            }
        }
    }
}
