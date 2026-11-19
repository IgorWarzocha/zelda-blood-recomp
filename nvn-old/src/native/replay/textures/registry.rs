//! Native allocation and source changes expire consumers at the mutable owner.
use super::{SourceReceipt, Texture};
use crate::native::{
    fast_map::FastMap,
    source_receipt::{Owner, Receipt},
};
use std::collections::hash_map;
use std::sync::Arc;

#[derive(Default)]
pub(in crate::native::replay) struct Registry {
    entries: FastMap<u64, Texture>,
    links: FastMap<u64, (Owner, Option<Arc<SourceReceipt>>)>,
}

impl Registry {
    pub(in crate::native::replay) fn subscribe(&mut self, serial: u64, receipt: &Receipt) {
        self.links.insert(serial, (Owner(receipt.clone()), None));
    }
    pub(super) fn linked_source(&self, serial: u64) -> Option<&Arc<SourceReceipt>> {
        self.links.get(&serial)?.1.as_ref()
    }
    pub(super) fn link_source(&mut self, serial: u64, source: Arc<SourceReceipt>) {
        self.links.get_mut(&serial).expect("subscribed source").1 = Some(source);
    }
    pub(in crate::native::replay) fn invalidate(&self, serial: u64) {
        if let Some((owner, _)) = self.links.get(&serial) {
            owner.0.invalidate();
        }
    }
    pub(in crate::native::replay) fn get(&self, serial: &u64) -> Option<&Texture> {
        self.entries.get(serial)
    }
    pub(in crate::native::replay) fn get_mut(&mut self, serial: &u64) -> Option<&mut Texture> {
        self.invalidate(*serial);
        self.entries.get_mut(serial)
    }
    pub(in crate::native::replay) fn insert(
        &mut self,
        serial: u64,
        texture: Texture,
    ) -> Option<Texture> {
        self.invalidate(serial);
        self.entries.insert(serial, texture)
    }
    pub(in crate::native::replay) fn remove(&mut self, serial: &u64) -> Option<Texture> {
        self.links.remove(serial);
        self.entries.remove(serial)
    }
    pub(in crate::native::replay) fn contains_key(&self, serial: &u64) -> bool {
        self.entries.contains_key(serial)
    }
    pub(in crate::native::replay) fn len(&self) -> usize {
        self.entries.len()
    }
    pub(in crate::native::replay) fn iter(&self) -> hash_map::Iter<'_, u64, Texture> {
        self.entries.iter()
    }
    pub(in crate::native::replay) fn values(&self) -> hash_map::Values<'_, u64, Texture> {
        self.entries.values()
    }
}

impl std::ops::Index<&u64> for Registry {
    type Output = Texture;
    fn index(&self, serial: &u64) -> &Self::Output {
        &self.entries[serial]
    }
}

impl<'a> IntoIterator for &'a Registry {
    type Item = (&'a u64, &'a Texture);
    type IntoIter = hash_map::Iter<'a, u64, Texture>;
    fn into_iter(self) -> Self::IntoIter {
        self.entries.iter()
    }
}
