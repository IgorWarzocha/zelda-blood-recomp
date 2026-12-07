//! Index the immutable native product that pending materials actually retain.
//! Scalar recipe identity nominates candidates; original view identity proves
//! equality. Weak publications carry neither book authority nor resource life.
use super::*;
use crate::graphics::guest_shaders::descriptors::{CatalogueRows, PackedRows, RowPage};
use platform::fast_hash::FastHashMap;
use std::{
    collections::VecDeque,
    fmt,
    hash::{Hash, Hasher},
    mem::size_of,
    sync::{OnceLock, Weak},
};

const INDEX_BUDGET: usize = 8 * 1024 * 1024;
type Rows = CatalogueRows<CheckedView>;
type Publication = OnceLock<Weak<nvn::SampledRows>>;

#[derive(Clone, Copy, Eq, PartialEq)]
struct Key {
    recipe: usize,
    class: ImageClass,
}
impl Hash for Key {
    fn hash<H: Hasher>(&self, out: &mut H) {
        self.recipe.hash(out);
        std::mem::discriminant(&self.class.shape).hash(out);
        std::mem::discriminant(&self.class.component).hash(out);
        self.class.arrayed.hash(out);
        self.class.multisampled.hash(out);
        self.class.depth.hash(out);
        self.class.format.hash(out);
        self.class.texel_swizzle.hash(out);
    }
}
struct Entry {
    // Prevent allocation-address reuse without retaining the scalar payload.
    _recipe: Weak<PackedRows>,
    publication: Arc<Publication>,
}

// Cover both container slack and weak allocation cells. The index owns
// neither the scalar/row arrays nor their physical image storage.
const ENTRY_CHARGE: usize = (4 * (size_of::<(Key, Entry)>() + size_of::<usize>())
    + 2 * size_of::<Key>()
    + size_of::<Publication>()
    + size_of::<PackedRows>()
    + size_of::<nvn::SampledRows>()
    + 6 * size_of::<usize>())
.next_power_of_two();

pub(super) struct Group {
    pub class: ImageClass,
    pub grouped: ImageClass,
    rows: Vec<Arc<RowPage<CheckedView>>>,
}
impl Group {
    pub fn with_capacity(class: ImageClass, grouped: ImageClass, capacity: usize) -> Self {
        Self {
            class,
            grouped,
            rows: Vec::with_capacity(capacity),
        }
    }
    pub fn push(&mut self, page: Arc<RowPage<CheckedView>>) {
        self.rows.push(page);
    }
}

#[derive(Default)]
struct Count {
    products: u64,
    rows: u64,
}
impl Count {
    fn add(&mut self, rows: usize) {
        self.products += 1;
        self.rows += rows as u64;
    }
}

#[derive(Default)]
pub(super) struct Products {
    entries: FastHashMap<Key, Entry>,
    order: VecDeque<Key>,
    recent_rows: Vec<(u64, ImageClass, Weak<Rows>)>,
    built: Count,
    absent: Count,
    unpublished: Count,
    expired: Count,
    unequal: Count,
    reused: Count,
    evictions: u64,
    checks_ns: u64,
}

#[inline]
fn pages_identity_hash(pages: &[Arc<RowPage<CheckedView>>]) -> u64 {
    let mut h = (pages.len() as u64).wrapping_mul(0x517c_c1b7_2722_0a95);
    for page in pages {
        h = (h ^ (Arc::as_ptr(page) as usize as u64)).wrapping_mul(0x517c_c1b7_2722_0a95);
    }
    h ^ (h >> 32)
}

impl Products {
    pub fn select(&mut self, group: Group) -> Arc<Rows> {
        let pages_hash = pages_identity_hash(&group.rows);
        for (idx, (h, class, weak)) in self.recent_rows.iter().enumerate() {
            if *h == pages_hash
                && *class == group.class
                && let Some(existing) = weak.upgrade()
                && existing.entries.pages.len() == group.rows.len()
                && existing
                    .entries
                    .pages
                    .iter()
                    .zip(&group.rows)
                    .all(|(a, b)| Arc::ptr_eq(a, b))
            {
                if idx != 0 {
                    self.recent_rows.swap(0, idx);
                }
                self.reused.add(existing.entries.len());
                return existing;
            }
        }
        let count = group.rows.iter().map(|page| page.entries.len()).sum();
        self.built.add(count);
        // The directory composes original typed pages. Only the resource-free
        // scalar key/ordinal recipe is packed for this exact catalogue shape.
        let rows = Arc::new(Rows::new(group.rows));
        let packed = rows.packed_owner();
        let key = Key {
            recipe: Arc::as_ptr(packed) as usize,
            class: group.class,
        };
        let started = platform::frame_trace::event_enabled("nvn_stage_preparation")
            .then(std::time::Instant::now);
        let prior = self.entries.get(&key);
        let candidate = match prior {
            None => {
                self.absent.add(count);
                None
            }
            Some(entry) => match entry.publication.get() {
                None => {
                    self.unpublished.add(count);
                    None
                }
                Some(native) => match native.upgrade() {
                    None => {
                        self.expired.add(count);
                        None
                    }
                    Some(native) => Some(native),
                },
            },
        };
        if let Some(native) = candidate {
            let same = native.get(count).is_none()
                && rows.values().enumerate().all(|(i, (view, access))| {
                    *access == n::ACCESS_READ
                        && match (view, native.get(i)) {
                            (CheckedView::Image(image), Some(row)) => image.matches_sampled(row),
                            _ => false,
                        }
                });
            if same {
                // New books still execute their own ordered input admission;
                // sharing this product never sets admitted_inputs or a witness.
                rows.publish_native(|| native);
                self.reused.add(count);
            } else {
                self.unequal.add(count);
            }
        }
        if let Some(started) = started {
            self.checks_ns += started.elapsed().as_nanos() as u64;
        }
        let entry = Entry {
            _recipe: Arc::downgrade(packed),
            publication: rows.native_publication.clone(),
        };
        if prior.is_none() {
            if (self.order.len() + 1) * ENTRY_CHARGE > INDEX_BUDGET {
                self.entries.remove(&self.order.pop_front().unwrap());
                self.evictions += u64::from(started.is_some());
            }
            self.order.push_back(key);
        }
        self.entries.insert(key, entry);
        self.recent_rows
            .retain(|(_, _, weak)| weak.strong_count() > 0);
        if self.recent_rows.len() >= 64 {
            self.recent_rows.pop();
        }
        self.recent_rows
            .push((pages_hash, group.class, Arc::downgrade(&rows)));
        rows
    }
}

impl fmt::Display for Products {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let entries = self.entries.len();
        // A conservative metadata bound includes weak allocation control cells.
        // The index never owns the row arrays or sampled image storage.
        let index_bytes =
            2 * self.entries.capacity() * (size_of::<(Key, Entry)>() + size_of::<usize>())
                + self.order.capacity() * size_of::<Key>()
                + entries
                    * (size_of::<Publication>()
                        + size_of::<PackedRows>()
                        + size_of::<nvn::SampledRows>()
                        + 6 * size_of::<usize>());
        write!(
            f,
            "catalogue_products_built={} catalogue_product_rows_built={} catalogue_native_checks_ns={} catalogue_native_index_entries={entries} catalogue_native_index_bound_bytes={index_bytes} catalogue_native_index_charged_bytes={} catalogue_native_index_limit_bytes={INDEX_BUDGET} catalogue_native_index_evictions={}",
            self.built.products,
            self.built.rows,
            self.checks_ns,
            entries * ENTRY_CHARGE,
            self.evictions
        )?;
        for (name, count) in [
            ("absent", &self.absent),
            ("unpublished", &self.unpublished),
            ("expired", &self.expired),
            ("unequal", &self.unequal),
            ("reused", &self.reused),
        ] {
            write!(
                f,
                " catalogue_native_{name}={} catalogue_native_rows_{name}={}",
                count.products, count.rows
            )?;
        }
        Ok(())
    }
}
