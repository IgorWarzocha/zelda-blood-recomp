//! Keep one resolved row allocation for each original immutable texture effect.
use super::*;
use std::mem::{size_of, size_of_val};

pub(super) struct Effect {
    all: Box<[Access]>,
    writers: Box<[usize]>,
    surface_id: u64,
    pub(super) bounds: Range<u64>,
    pub(super) cpu_inputs: Box<[CpuInput]>,
    pub(super) ready: Arc<AtomicU64>,
    pub(super) exclusive_ready: AtomicU64,
}

pub(super) struct CpuInput {
    pub surface: nvn::Surface,
    pub input: Arc<super::super::LinearInput>,
    pub physical: Range<u64>,
}

impl Effect {
    pub fn new(mut all: Vec<Access>) -> Self {
        all.sort_by_key(|a| a.image.surface.identity());
        let surface_id = all.first().map_or(0, |a| a.image.surface.identity());
        let mut min_start = u64::MAX;
        let mut max_end = 0u64;
        for access in &all {
            if let (Some(first), Some(last)) = (
                access.image.geometry.ranges.first(),
                access.image.geometry.ranges.last(),
            ) {
                min_start = min_start.min(first.start);
                max_end = max_end.max(last.end);
            }
        }
        let bounds = if min_start < max_end {
            min_start..max_end
        } else {
            0..0
        };
        Self {
            writers: all
                .iter()
                .enumerate()
                .filter_map(|(i, a)| a.write.then_some(i))
                .collect(),
            all: all.into_boxed_slice(),
            surface_id,
            bounds,
            cpu_inputs: Box::default(),
            ready: Arc::default(),
            exclusive_ready: AtomicU64::new(0),
        }
    }

    pub fn len(&self) -> usize {
        self.all.len()
    }

    #[inline]
    fn surface(&self) -> u64 {
        self.surface_id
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
            + size_of_val(self.cpu_inputs.as_ref())
    }
}

/// Descriptor effects::Builder groups every view/array effect by one original
/// surface. Sort those existing owners directly, without splitting their rows
/// or constructing another material-wide ordering index.
pub(super) fn material(mut effects: Vec<Arc<Effect>>) -> Arc<[Arc<Effect>]> {
    effects.sort_unstable_by_key(|effect| effect.surface());
    effects.into()
}

pub(super) fn visit_selected_arcs<'a>(
    effects: &'a [Arc<Effect>],
    surfaces: Option<&[u64]>,
    mut visit: impl FnMut(&'a Arc<Effect>),
) {
    match surfaces {
        None => {
            for effect in effects {
                visit(effect);
            }
        }
        Some(surfaces) => {
            let mut rest = effects;
            for &id in surfaces {
                if rest.is_empty() {
                    break;
                }
                let first = if rest[0].surface() >= id {
                    0
                } else {
                    rest.partition_point(|effect| effect.surface() < id)
                };
                rest = &rest[first..];
                let mut count = 0;
                while count < rest.len() && rest[count].surface() == id {
                    visit(&rest[count]);
                    count += 1;
                }
                rest = &rest[count..];
            }
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct Group<'a> {
    pub(super) effect: &'a Effect,
}

impl<'a> Group<'a> {
    pub fn new(effect: &'a Effect) -> Self {
        Self { effect }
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
}
