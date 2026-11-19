//! Native allocation and source changes expire consumers at the mutable owner.
use super::Texture;
use crate::native::{
    fast_map::FastMap,
    source_receipt::{Receipt, Subscribers},
};
use std::collections::hash_map;

#[derive(Default)]
pub(in crate::native::replay) struct Registry {
    entries: FastMap<u64, Texture>,
    readers: FastMap<u64, Subscribers>,
    registrations: u16,
}

impl Registry {
    pub(in crate::native::replay) fn subscribe(&mut self, serial: u64, receipt: &Receipt) {
        self.registrations += 1;
        if self.registrations == 256 {
            self.registrations = 0;
            self.readers.retain(|_, readers| readers.prune());
        }
        self.readers
            .entry(serial)
            .or_default()
            .subscribe(0, 1, receipt);
    }
    pub(in crate::native::replay) fn invalidate(&self, serial: u64) {
        if let Some(readers) = self.readers.get(&serial) {
            readers.invalidate(0, 1);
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
        self.readers.remove(serial);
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
