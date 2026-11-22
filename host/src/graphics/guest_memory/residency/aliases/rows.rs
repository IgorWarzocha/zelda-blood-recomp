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

pub(super) struct Rows {
    segments: Box<[Arc<Segment>]>,
    len: usize,
    read_only: bool,
    range_visits: usize,
}

impl Rows {
    pub fn new(mut segments: Vec<Arc<Segment>>) -> Self {
        segments.sort_unstable_by_key(|segment| segment.surface());
        let len = segments.iter().map(|s| s.len()).sum();
        let read_only = segments.iter().all(|s| s.writers.is_empty());
        let range_visits = segments.iter().map(|s| s.range_visits).sum();
        Self {
            segments: segments.into_boxed_slice(),
            len,
            read_only,
            range_visits,
        }
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub(super) fn touches(&self, surfaces: &std::collections::HashSet<u64>) -> bool {
        self.segments
            .iter()
            .any(|segment| surfaces.contains(&segment.surface()))
    }

    pub fn all(&self) -> impl Iterator<Item = &Access> + Clone {
        self.segments.iter().flat_map(|s| s.all.iter())
    }

    pub fn writers(&self) -> impl Iterator<Item = &Access> {
        self.segments.iter().flat_map(|s| s.writes())
    }

    pub fn surface(&self, id: u64) -> impl Iterator<Item = &Arc<Segment>> {
        let first = self.segments.partition_point(|s| s.surface() < id);
        let tail = &self.segments[first..];
        let count = tail.partition_point(|s| s.surface() == id);
        tail[..count].iter()
    }
}

/// Keep the original immutable effect owner through ordered selection. A full
/// material can lend one readiness certificate for all of its selected images.
#[derive(Clone, Copy)]
pub(super) enum Group<'a> {
    Material(&'a Arc<Rows>),
    Segment(&'a Arc<Segment>),
}

impl<'a> Group<'a> {
    pub fn identity(self) -> usize {
        match self {
            Self::Material(rows) => Arc::as_ptr(rows) as usize,
            Self::Segment(segment) => Arc::as_ptr(segment) as usize,
        }
    }

    pub fn lifetime(self) -> Weak<dyn Send + Sync> {
        let owner: Arc<dyn Send + Sync> = match self {
            Self::Material(rows) => rows.clone(),
            Self::Segment(segment) => segment.clone(),
        };
        Arc::downgrade(&owner)
    }

    fn segments(self) -> &'a [Arc<Segment>] {
        match self {
            Self::Material(rows) => &rows.segments,
            Self::Segment(segment) => std::slice::from_ref(segment),
        }
    }

    pub fn all(self) -> impl Iterator<Item = &'a Access> + Clone {
        self.segments().iter().flat_map(|s| s.accesses())
    }

    pub fn writes(self) -> impl Iterator<Item = &'a Access> + Clone {
        self.segments().iter().flat_map(|s| s.writes())
    }

    pub fn read_only(self) -> bool {
        match self {
            Self::Material(rows) => rows.read_only,
            Self::Segment(segment) => segment.writers.is_empty(),
        }
    }

    pub fn len(self) -> usize {
        match self {
            Self::Material(rows) => rows.len,
            Self::Segment(segment) => segment.len(),
        }
    }

    pub fn range_visits(self) -> usize {
        match self {
            Self::Material(rows) => rows.range_visits,
            Self::Segment(segment) => segment.range_visits,
        }
    }
}
