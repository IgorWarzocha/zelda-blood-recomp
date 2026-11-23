//! Equal sealed source occurrences with no live replacements lend the
//! already-recorded tape and operands. The idle index retains no Source.
use super::*;
use crate::{Surface, WeakSurface};

pub(super) type Key = Arc<[u64]>;

pub(super) fn key<'a>(streams: impl Iterator<Item = Stream<'a>>) -> Option<Vec<u64>> {
    streams
        .map(|stream| {
            (stream.bridges.is_empty()
                && stream.launches.is_empty()
                && stream.gate.is_none()
                && stream.storage_override.is_none())
            .then_some(stream.source.identity)
        })
        .collect()
}

#[derive(Clone, Copy)]
pub(super) struct Counts {
    pub draws: u64,
    pub entries: u64,
    pub dispatches: u64,
    pub replicas: u64,
    pub record_bytes: u64,
    pub published_reads: u64,
}

impl From<&Input<'_>> for Counts {
    fn from(input: &Input<'_>) -> Self {
        Self {
            draws: input.draws.len() as u64,
            entries: input.entries.len() as u64,
            dispatches: input.dispatches,
            replicas: input.replicas,
            record_bytes: input.record_bytes,
            published_reads: input.published_reads,
        }
    }
}

pub(super) struct Invocation {
    pub key: Key,
    pub counts: Counts,
    seed_images: Box<[WeakSurface]>,
}

impl Invocation {
    pub fn new(key: Vec<u64>, counts: Counts, seed_images: &[Surface]) -> Self {
        Self {
            key: key.into(),
            counts,
            seed_images: seed_images.iter().map(Surface::downgrade).collect(),
        }
    }

    pub fn seeds(&self) -> Vec<Surface> {
        self.seed_images
            .iter()
            .filter_map(WeakSurface::upgrade)
            .filter(|surface| surface.pending_seed().is_some())
            .collect()
    }

    pub fn bytes(&self) -> u64 {
        (std::mem::size_of_val(self.key.as_ref())
            + std::mem::size_of_val(self.seed_images.as_ref())) as u64
    }
}

impl Idle {
    pub(super) fn take_exact(&mut self, key: &[u64], engine: &Arc<Engine>) -> Option<Template> {
        let (_, hash, command) = *self.exact.get(key)?;
        let rows = self.rows.get_mut(&hash)?;
        let at = rows.iter().position(|row| {
            row.command.buffer.as_raw() == command && Arc::ptr_eq(&row._engine, engine)
        })?;
        let tape = rows.swap_remove(at);
        if rows.is_empty() {
            self.rows.remove(&hash);
        }
        self.remove(&tape);
        Some(tape)
    }

    pub(super) fn remove(&mut self, template: &Template) {
        self.remove_charge(template);
        let recency = template.recency();
        self.recency.remove(&recency);
        if let Some(exact) = &template.exact
            && self.exact.get(&exact.key) == Some(&recency)
        {
            self.exact.remove(&exact.key);
        }
    }
}
