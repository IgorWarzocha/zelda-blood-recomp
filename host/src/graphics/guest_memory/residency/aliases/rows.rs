//! Materials compose original resolved view segments without copying their rows.
use super::*;
use std::mem::{size_of, size_of_val};

pub(super) struct Segment {
    all: Box<[Access]>,
    writers: Box<[usize]>,
}

impl Segment {
    fn new(all: Vec<Access>) -> Self {
        let writers = all
            .iter()
            .enumerate()
            .filter_map(|(i, access)| access.write.then_some(i))
            .collect();
        Self {
            all: all.into_boxed_slice(),
            writers,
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
}

impl Rows {
    pub fn new(mut segments: Vec<Arc<Segment>>) -> Self {
        segments.sort_unstable_by_key(|segment| segment.surface());
        let len = segments.iter().map(|s| s.len()).sum();
        Self {
            segments: segments.into_boxed_slice(),
            len,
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

    pub fn slices(&self) -> impl Iterator<Item = &[Access]> {
        self.segments.iter().map(|s| s.all.as_ref())
    }

    pub fn surface(&self, id: u64) -> impl Iterator<Item = &[Access]> {
        let first = self.segments.partition_point(|s| s.surface() < id);
        let tail = &self.segments[first..];
        let count = tail.partition_point(|s| s.surface() == id);
        tail[..count].iter().map(|s| s.all.as_ref())
    }
}
