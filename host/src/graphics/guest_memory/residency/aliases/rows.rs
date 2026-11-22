//! Materials compose original resolved view segments without copying their rows.
use super::*;
use std::mem::{size_of, size_of_val};

pub(super) struct Segment {
    all: Box<[Access]>,
    writers: Box<[usize]>,
    range_visits: usize,
}

impl Segment {
    fn new(all: Vec<Access>) -> Self {
        let writers = all
            .iter()
            .enumerate()
            .filter_map(|(i, access)| access.write.then_some(i))
            .collect();
        let range_visits = all
            .iter()
            .filter(|a| a.read)
            .map(|a| a.image.geometry.ranges.len())
            .sum();
        Self {
            all: all.into_boxed_slice(),
            writers,
            range_visits,
        }
    }

    pub fn split(mut all: Vec<Access>) -> Arc<[Arc<Self>]> {
        all.sort_by_key(|a| a.image.surface.identity());
        let mut groups = Vec::new();
        let mut current = Vec::new();
        let mut surface = None;
        for access in all {
            let next = access.image.surface.identity();
            if surface.is_some_and(|old| old != next) {
                groups.push(Arc::new(Self::new(std::mem::take(&mut current))));
            }
            surface = Some(next);
            current.push(access);
        }
        if !current.is_empty() {
            groups.push(Arc::new(Self::new(current)));
        }
        groups.into()
    }

    pub(super) fn surface(&self) -> u64 {
        self.all[0].image.surface.identity()
    }

    pub fn len(&self) -> usize {
        self.all.len()
    }

    pub(super) fn accesses(&self) -> &[Access] {
        &self.all
    }

    pub(super) fn writes(&self) -> impl Iterator<Item = &Access> + Clone {
        self.writers.iter().map(|&i| &self.all[i])
    }

    pub fn bytes(&self) -> usize {
        size_of::<Self>()
            + 2 * size_of::<usize>()
            + size_of_val(self.all.as_ref())
            + size_of_val(self.writers.as_ref())
    }
}

/// One original immutable texture-effect product. Material combinations borrow
/// this owner instead of retaining another Arc for every image segment.
pub(super) struct Effect {
    pub segments: Arc<[Arc<Segment>]>,
    len: usize,
    read_only: bool,
    range_visits: usize,
}

impl Effect {
    pub fn new(segments: Arc<[Arc<Segment>]>) -> Self {
        Self {
            len: segments.iter().map(|s| s.len()).sum(),
            read_only: segments.iter().all(|s| s.writers.is_empty()),
            range_visits: segments.iter().map(|s| s.range_visits).sum(),
            segments,
        }
    }

    pub fn len(&self) -> usize {
        self.len
    }
}

pub(super) struct Rows {
    effects: Box<[Arc<Effect>]>,
    // Preserve the original globally surface-sorted operation order without
    // cloning every segment owner into each material combination.
    order: Box<[(usize, usize)]>,
    len: usize,
    read_only: bool,
    range_visits: usize,
}

impl Rows {
    pub fn new(effects: Vec<Arc<Effect>>) -> Self {
        let mut order: Vec<_> = effects
            .iter()
            .enumerate()
            .flat_map(|(effect, rows)| {
                (0..rows.segments.len()).map(move |segment| (effect, segment))
            })
            .collect();
        order.sort_unstable_by_key(|&(e, s)| effects[e].segments[s].surface());
        Self {
            len: effects.iter().map(|e| e.len).sum(),
            read_only: effects.iter().all(|e| e.read_only),
            range_visits: effects.iter().map(|e| e.range_visits).sum(),
            effects: effects.into_boxed_slice(),
            order: order.into_boxed_slice(),
        }
    }

    pub fn len(&self) -> usize {
        self.len
    }

    fn segment(&self, &(effect, segment): &(usize, usize)) -> &Arc<Segment> {
        &self.effects[effect].segments[segment]
    }

    fn segments(&self) -> impl Iterator<Item = &Arc<Segment>> + Clone {
        self.order.iter().map(|at| self.segment(at))
    }

    pub(super) fn touches(&self, surfaces: &std::collections::HashSet<u64>) -> bool {
        self.segments()
            .any(|segment| surfaces.contains(&segment.surface()))
    }

    pub fn all(&self) -> impl Iterator<Item = &Access> + Clone {
        self.segments().flat_map(|s| s.all.iter())
    }

    pub fn writers(&self) -> impl Iterator<Item = &Access> {
        self.segments().flat_map(|s| s.writes())
    }

    pub fn surface(&self, id: u64) -> impl Iterator<Item = &Arc<Segment>> {
        let first = self
            .order
            .partition_point(|at| self.segment(at).surface() < id);
        let tail = &self.order[first..];
        let count = tail.partition_point(|at| self.segment(at).surface() == id);
        tail[..count].iter().map(|at| self.segment(at))
    }
}

/// Readiness belongs to the original immutable effect products. A material
/// certificate composes their flags; it does not resubscribe to every image.
#[derive(Clone, Copy)]
pub(super) enum Group<'a> {
    Material(&'a Arc<Rows>),
    Effect(&'a Arc<Effect>),
    Segment(&'a Arc<Segment>),
}

impl<'a> Group<'a> {
    pub fn identity(self) -> usize {
        match self {
            Self::Material(rows) => Arc::as_ptr(rows) as usize,
            Self::Effect(effect) => Arc::as_ptr(effect) as usize,
            Self::Segment(segment) => Arc::as_ptr(segment) as usize,
        }
    }

    pub fn lifetime(self) -> Weak<dyn Send + Sync> {
        let owner: Arc<dyn Send + Sync> = match self {
            Self::Material(rows) => rows.clone(),
            Self::Effect(effect) => effect.clone(),
            Self::Segment(segment) => segment.clone(),
        };
        Arc::downgrade(&owner)
    }

    pub fn effects(self) -> Option<&'a [Arc<Effect>]> {
        match self {
            Self::Material(rows) => Some(&rows.effects),
            _ => None,
        }
    }

    fn segments(self) -> impl Iterator<Item = &'a Arc<Segment>> + Clone {
        let (rows, effect, segment) = match self {
            Self::Material(rows) => (Some(rows), None, None),
            Self::Effect(effect) => (None, Some(effect), None),
            Self::Segment(segment) => (None, None, Some(segment)),
        };
        rows.into_iter()
            .flat_map(|r| r.segments())
            .chain(effect.into_iter().flat_map(|e| e.segments.iter()))
            .chain(segment)
    }

    pub fn all(self) -> impl Iterator<Item = &'a Access> + Clone {
        self.segments().flat_map(|s| s.accesses())
    }

    pub fn writes(self) -> impl Iterator<Item = &'a Access> + Clone {
        self.segments().flat_map(|s| s.writes())
    }

    pub fn read_only(self) -> bool {
        match self {
            Self::Material(rows) => rows.read_only,
            Self::Effect(effect) => effect.read_only,
            Self::Segment(segment) => segment.writers.is_empty(),
        }
    }

    pub fn len(self) -> usize {
        match self {
            Self::Material(rows) => rows.len,
            Self::Effect(effect) => effect.len,
            Self::Segment(segment) => segment.len(),
        }
    }

    pub fn range_visits(self) -> usize {
        match self {
            Self::Material(rows) => rows.range_visits,
            Self::Effect(effect) => effect.range_visits,
            Self::Segment(segment) => segment.range_visits,
        }
    }
}
