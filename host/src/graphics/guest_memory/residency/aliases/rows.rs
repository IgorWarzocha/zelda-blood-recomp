//! Keep one resolved row allocation for each original immutable texture effect.
use super::*;
use std::mem::{size_of, size_of_val};

pub(super) struct Effect {
    all: Box<[Access]>,
    writers: Box<[usize]>,
    range_visits: usize,
    pub(super) ready: Arc<AtomicU64>,
}

impl Effect {
    pub fn new(mut all: Vec<Access>) -> Self {
        all.sort_by_key(|a| a.image.surface.identity());
        Self {
            writers: all
                .iter()
                .enumerate()
                .filter_map(|(i, a)| a.write.then_some(i))
                .collect(),
            range_visits: all
                .iter()
                .filter(|a| a.read)
                .map(|a| a.image.geometry.ranges.len())
                .sum(),
            all: all.into_boxed_slice(),
            ready: Arc::default(),
        }
    }

    pub fn len(&self) -> usize {
        self.all.len()
    }

    fn surface(&self) -> u64 {
        self.all[0].image.surface.identity()
    }

    pub fn touches(&self, surfaces: &std::collections::HashSet<u64>) -> bool {
        self.all
            .iter()
            .any(|access| surfaces.contains(&access.image.surface.identity()))
    }

    pub fn bytes(&self) -> usize {
        size_of::<Self>()
            + 4 * size_of::<usize>()
            + size_of::<AtomicU64>()
            + size_of_val(self.all.as_ref())
            + size_of_val(self.writers.as_ref())
    }
}

/// Descriptor effects::Builder groups every view/array effect by one original
/// surface. Sort those existing owners directly, without splitting their rows
/// or constructing another material-wide ordering index.
pub(super) fn material(mut effects: Vec<Arc<Effect>>) -> Arc<[Arc<Effect>]> {
    effects.sort_unstable_by_key(|effect| effect.surface());
    effects.into()
}

pub(super) fn selected<'a>(
    effects: &'a [Arc<Effect>],
    surfaces: Option<&'a [u64]>,
) -> impl Iterator<Item = Group<'a>> + Clone {
    surfaces
        .is_none()
        .then_some(effects)
        .into_iter()
        .flatten()
        .map(|effect| Group::new(effect))
        .chain(surfaces.into_iter().flatten().flat_map(move |&id| {
            let first = effects.partition_point(|effect| effect.surface() < id);
            let tail = &effects[first..];
            let count = tail.partition_point(|effect| effect.surface() == id);
            tail[..count].iter().map(|effect| Group {
                effect,
                selected: true,
            })
        }))
}

#[derive(Clone, Copy)]
pub(super) struct Group<'a> {
    pub(super) effect: &'a Effect,
    pub(super) selected: bool,
}

impl<'a> Group<'a> {
    pub fn new(effect: &'a Effect) -> Self {
        Self {
            effect,
            selected: false,
        }
    }

    pub fn all(self) -> std::slice::Iter<'a, Access> {
        self.effect.all.iter()
    }

    pub fn writes(self) -> impl Iterator<Item = &'a Access> + Clone {
        self.effect
            .writers
            .iter()
            .map(move |&i| &self.effect.all[i])
    }

    pub fn read_only(self) -> bool {
        self.effect.writers.is_empty()
    }

    pub fn len(self) -> usize {
        self.effect.all.len()
    }

    pub fn range_visits(self) -> usize {
        self.effect.range_visits
    }
}
