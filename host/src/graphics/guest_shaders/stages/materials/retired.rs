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
