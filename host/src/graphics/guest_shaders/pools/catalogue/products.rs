//! Class products retain original view owners; new books supply their own
//! eligibility. This weak index carries no book or descriptor witness.
use super::*;
use crate::graphics::guest_shaders::descriptors::CatalogueRows;
use std::{
    collections::{HashMap, VecDeque},
    fmt,
    hash::{DefaultHasher, Hash, Hasher},
    sync::Weak,
};

const MAX_CLASSES: usize = 256;
type Key = (u64, usize);
type Rows = CatalogueRows<CheckedView>;

pub(super) struct Group {
    pub class: ImageClass,
    rows: Vec<(u32, (CheckedView, u32))>,
    identity: DefaultHasher,
}

impl Group {
    pub fn new(class: ImageClass) -> Self {
        Self {
            class,
            rows: Vec::new(),
            identity: DefaultHasher::new(),
        }
    }

    pub fn push(&mut self, id: u32, view: CheckedView, access: u32) {
        // Fold identities during the existing ordered classification walk.
        // A later material request borrows Catalogue::wide's published Arc.
        id.hash(&mut self.identity);
        access.hash(&mut self.identity);
        match &view {
            CheckedView::Image(image) => {
                0_u8.hash(&mut self.identity);
                Arc::as_ptr(image).hash(&mut self.identity);
            }
            CheckedView::NullSlot(at) => {
                1_u8.hash(&mut self.identity);
                at.hash(&mut self.identity);
            }
        }
        self.rows.push((id, (view, access)));
    }
}

#[derive(Default)]
pub(super) struct Products {
    entries: HashMap<Key, Weak<Rows>>,
    order: VecDeque<Key>,
    built: u64,
    reused: u64,
    built_rows: u64,
    reused_rows: u64,
    absent: u64,
    expired: u64,
    unequal: u64,
    checks_ns: u64,
}

impl Products {
    pub fn select(&mut self, group: Group) -> Arc<Rows> {
        let key = (group.identity.finish(), group.rows.len());
        let started = platform::frame_trace::event_enabled("nvn_stage_preparation")
            .then(std::time::Instant::now);
        let hit = match self.entries.get(&key).map(Weak::upgrade) {
            None => {
                self.absent += 1;
                None
            }
            Some(None) => {
                self.expired += 1;
                None
            }
            Some(Some(rows)) => {
                let same = rows.same_rows(&group.rows, |a, b| match (a, b) {
                    (CheckedView::Image(a), CheckedView::Image(b)) => Arc::ptr_eq(a, b),
                    (CheckedView::NullSlot(a), CheckedView::NullSlot(b)) => a == b,
                    _ => false,
                });
                if same {
                    Some(rows)
                } else {
                    self.unequal += 1;
                    None
                }
            }
        };
        if let Some(started) = started {
            self.checks_ns += started.elapsed().as_nanos() as u64;
        }
        if let Some(rows) = hit {
            self.reused += 1;
            self.reused_rows += group.rows.len() as u64;
            return rows;
        }
        self.built += 1;
        self.built_rows += group.rows.len() as u64;
        // IDs are unique and ascending, preserving native ordinals and the
        // first row's auxiliary class metadata. Hash collisions only miss.
        let rows = Arc::new(Rows::new(group.rows.into_iter().collect()));
        if self.entries.insert(key, Arc::downgrade(&rows)).is_none() {
            self.order.push_back(key);
        }
        while self.order.len() > MAX_CLASSES {
            self.entries.remove(&self.order.pop_front().unwrap());
        }
        rows
    }
}

impl fmt::Display for Products {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self {
            built,
            reused,
            built_rows,
            reused_rows,
            absent,
            expired,
            unequal,
            checks_ns,
            ..
        } = self;
        let entries = self.entries.len();
        write!(
            f,
            "catalogue_products_built={built} catalogue_products_reused={reused} catalogue_product_rows_built={built_rows} catalogue_product_rows_reused={reused_rows} catalogue_product_absent={absent} catalogue_product_expired={expired} catalogue_product_unequal={unequal} catalogue_product_checks_ns={checks_ns} catalogue_product_index_entries={entries}"
        )
    }
}
