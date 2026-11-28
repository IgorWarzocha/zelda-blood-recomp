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
        if let Some((key, entry)) = self.entries.get_key_value(rows.as_ref()) {
            let key = key.clone();
            if let Some(owner) = entry.owner.upgrade() {
                self.entries.get_mut(key.as_ref()).unwrap().referenced = true;
                return DescriptorLayout(owner);
            }
            // Keep the original scalar key and its position. An expired weak
            // owner grants no qualification to the replacement allocation.
            let layout = DescriptorLayout::new(key.clone());
            let entry = self.entries.get_mut(key.as_ref()).unwrap();
            entry.owner = Arc::downgrade(&layout.0);
            entry.referenced = true;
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
