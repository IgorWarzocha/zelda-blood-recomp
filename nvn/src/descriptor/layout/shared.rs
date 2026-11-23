//! Material changes borrow the same exact scalar stage ABI. Resource versions,
//! image effects and the physical heap remain qualified by their original owners.
use super::*;
use std::{
    collections::HashMap,
    mem::{size_of, size_of_val},
    sync::OnceLock,
};

const INDEX_BYTES: usize = 4 * 1024 * 1024;
static INDEX: OnceLock<Mutex<Index>> = OnceLock::new();

struct Entry {
    owner: Weak<Layout>,
    referenced: bool,
    bytes: usize,
}

#[derive(Default)]
struct Index {
    entries: HashMap<Arc<[BindingLayout]>, Entry>,
    order: VecDeque<Arc<[BindingLayout]>>,
    bytes: usize,
    next_cleanup: usize,
    requests: u64,
    lends: u64,
    recreated: u64,
    pruned: u64,
    evicted: u64,
    refused: u64,
}

pub(super) fn layout(rows: Arc<[BindingLayout]>) -> DescriptorLayout {
    INDEX
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .get(rows)
}

impl Index {
    fn get(&mut self, rows: Arc<[BindingLayout]>) -> DescriptorLayout {
        self.requests += 1;
        if let Some((key, entry)) = self.entries.get_key_value(rows.as_ref()) {
            let key = key.clone();
            if let Some(owner) = entry.owner.upgrade() {
                self.entries.get_mut(key.as_ref()).unwrap().referenced = true;
                self.lends += 1;
                return DescriptorLayout(owner);
            }
            // Keep the original scalar key and its position. An expired weak
            // owner grants no qualification to the replacement allocation.
            let layout = DescriptorLayout::new(key.clone());
            let entry = self.entries.get_mut(key.as_ref()).unwrap();
            entry.owner = Arc::downgrade(&layout.0);
            entry.referenced = true;
            self.recreated += 1;
            return layout;
        }
        self.prune();
        let bytes = size_of_val(rows.as_ref())
            + 2 * size_of::<usize>()
            + size_of::<Layout>()
            + 2 * size_of::<usize>()
            + 4 * size_of::<(Arc<[BindingLayout]>, Entry)>()
            + 2 * size_of::<Arc<[BindingLayout]>>();
        let layout = DescriptorLayout::new(rows.clone());
        if bytes > INDEX_BYTES {
            self.refused += 1;
            return layout;
        }
        while self.bytes + bytes > INDEX_BYTES {
            self.evict();
        }
        self.entries.insert(
            rows.clone(),
            Entry {
                owner: Arc::downgrade(&layout.0),
                referenced: true,
                bytes,
            },
        );
        self.order.push_back(rows);
        self.bytes += bytes;
        layout
    }

    fn prune(&mut self) {
        if self.entries.len() < self.next_cleanup.max(16) {
            return;
        }
        self.entries.retain(|_, entry| {
            if entry.owner.strong_count() != 0 {
                true
            } else {
                self.bytes -= entry.bytes;
                self.pruned += 1;
                false
            }
        });
        self.order.retain(|key| self.entries.contains_key(key));
        self.compact();
        self.next_cleanup = self.entries.len().saturating_mul(2).max(16);
    }

    fn evict(&mut self) {
        loop {
            let key = self.order.pop_front().expect("retained scalar layout");
            let entry = self.entries.get_mut(&key).unwrap();
            if std::mem::take(&mut entry.referenced) && entry.owner.strong_count() != 0 {
                self.order.push_back(key);
                continue;
            }
            let old = self.entries.remove(&key).unwrap();
            self.bytes -= old.bytes;
            self.evicted += 1;
            self.compact();
            return;
        }
    }

    fn compact(&mut self) {
        if self.entries.capacity() > self.entries.len().saturating_mul(2) {
            self.entries.shrink_to_fit();
        }
        if self.order.capacity() > self.order.len().saturating_mul(2) {
            self.order.shrink_to_fit();
        }
    }
}

pub(super) fn totals() -> impl std::fmt::Display {
    struct Totals([u64; 8]);
    impl std::fmt::Display for Totals {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            let [
                requests,
                lends,
                recreated,
                pruned,
                evicted,
                refused,
                entries,
                bytes,
            ] = self.0;
            write!(
                f,
                "typed_layout_shared_requests={requests} typed_layout_shared_lends={lends} typed_layout_shared_recreated={recreated} typed_layout_shared_pruned={pruned} typed_layout_shared_evicted={evicted} typed_layout_shared_refused={refused} typed_layout_index_entries={entries} typed_layout_index_bytes={bytes}"
            )
        }
    }
    let values = INDEX.get().map_or([0; 8], |index| {
        let index = index.lock().unwrap_or_else(|p| p.into_inner());
        [
            index.requests,
            index.lends,
            index.recreated,
            index.pruned,
            index.evicted,
            index.refused,
            index.entries.len() as u64,
            index.bytes as u64,
        ]
    });
    Totals(values)
}
