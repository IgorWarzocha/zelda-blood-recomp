//! Equal-base buffer wrappers retain their original ascending object order.
use super::pages::Pages;
use std::sync::Arc;

#[derive(Clone)]
pub(super) enum Objects {
    One(u64),
    Many(Arc<Pages<(), 2>>),
}

impl Objects {
    pub(super) fn insert(&mut self, object: u64) {
        match self {
            Self::One(old) if *old == object => {}
            Self::One(old) => {
                let mut objects = Pages::default();
                objects.insert(*old, ());
                objects.insert(object, ());
                *self = Self::Many(Arc::new(objects));
            }
            Self::Many(objects) => {
                if !objects.contains_key(&object) {
                    Arc::make_mut(objects).insert(object, ());
                }
            }
        }
    }

    /// Remove one member and report whether the caller must remove this row.
    pub(super) fn remove(&mut self, object: u64) -> bool {
        match self {
            Self::One(old) => *old == object,
            Self::Many(objects) => {
                if !objects.contains_key(&object) {
                    return false;
                }
                let objects = Arc::make_mut(objects);
                objects.remove(&object);
                match objects.len() {
                    0 => true,
                    1 => {
                        let only = *objects.iter().next().expect("one buffer object").0;
                        *self = Self::One(only);
                        false
                    }
                    _ => false,
                }
            }
        }
    }

    pub(super) fn iter(&self) -> impl DoubleEndedIterator<Item = &u64> {
        let (one, many) = match self {
            Self::One(object) => (Some(object), None),
            Self::Many(objects) => (None, Some(objects)),
        };
        one.into_iter().chain(
            many.into_iter()
                .flat_map(|objects| objects.iter().map(|(key, _)| key)),
        )
    }
}
