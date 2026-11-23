//! Fixed Vulkan operands have weak incarnation witnesses. Shader operands do not.
use super::plan::{Input, Kind};
use crate::{
    Error, Samples,
    allocation::Buffer,
    commands::Op,
    execute::{DispatchIdentity, GeneratedIdentity},
};
use std::sync::{Arc, Weak};

pub(super) struct Identity {
    kinds: Vec<Kind>,
    sources: Vec<u32>,
    entry: [u64; 4],
    graphics: Vec<Arc<GeneratedIdentity>>,
    dispatch: Vec<(usize, DispatchIdentity)>,
    counters: Vec<Option<Samples>>,
    copies: Vec<(usize, Vec<Weak<Buffer>>)>,
    replicas: Vec<(usize, [crate::WeakSurface; 2])>,
    pub charges: Vec<(usize, u64)>,
}

impl Identity {
    pub fn private_bytes(&self) -> u64 {
        fn vec_bytes<T>(v: &Vec<T>) -> usize {
            v.capacity() * std::mem::size_of::<T>()
        }
        (std::mem::size_of::<Self>()
            + vec_bytes(&self.kinds)
            + vec_bytes(&self.sources)
            + vec_bytes(&self.graphics)
            + vec_bytes(&self.dispatch)
            + vec_bytes(&self.counters)
            + vec_bytes(&self.copies)
            + vec_bytes(&self.replicas)
            + vec_bytes(&self.charges)
            + self
                .kinds
                .iter()
                .map(|kind| match kind {
                    Kind::Draw { images, .. } => vec_bytes(images),
                    _ => 0,
                })
                .sum::<usize>()
            + self
                .copies
                .iter()
                .map(|(_, owners)| vec_bytes(owners))
                .sum::<usize>()) as u64
    }

    pub fn live(&self) -> bool {
        self.expired() == 0
    }

    pub fn expired(&self) -> u8 {
        self.graphics
            .iter()
            .fold(0, |mask, identity| mask | identity.expired())
            | (u8::from(
                self.copies
                    .iter()
                    .flat_map(|(_, owners)| owners)
                    .any(|owner| owner.strong_count() == 0)
                    || self.dispatch.iter().any(|(_, dispatch)| !dispatch.live())
                    || self
                        .replicas
                        .iter()
                        .flat_map(|(_, images)| images)
                        .any(|image| !image.is_live()),
            ) << 4)
    }

    pub fn capture(input: &Input<'_>) -> Result<Self, Error> {
        let graphics: Vec<_> = input.draws.iter().map(|draw| draw.fixed.clone()).collect();
        let mut charges = Vec::new();
        for identity in &graphics {
            identity.charges(&mut charges);
        }
        charges.sort_unstable_by_key(|(owner, _)| *owner);
        charges.dedup_by_key(|(owner, _)| *owner);
        let mut counters = Vec::new();
        let mut copies = Vec::new();
        let mut replicas = Vec::new();
        let mut dispatch = Vec::new();
        for (at, entry) in input.entries.iter().enumerate() {
            if matches!(input.kinds[at], Kind::Dispatch { .. }) {
                let Op::Launch(launch) = entry.op else {
                    unreachable!()
                };
                dispatch.push((
                    at,
                    DispatchIdentity::capture(launch)
                        .ok_or(Error::Invalid("retained tape dispatch qualification"))?,
                ));
            }
            counters.push(counter(entry.op).cloned());
            let owners = fixed_buffers(entry.op);
            if !owners.is_empty() {
                copies.push((at, owners.into_iter().map(Arc::downgrade).collect()));
            }
            if let Op::CopyImage(copy) = entry.op {
                replicas.push((at, [copy.src.downgrade(), copy.dst.downgrade()]));
            }
        }
        Ok(Self {
            kinds: input.kinds.clone(),
            sources: input.sources.clone(),
            entry: input.entry,
            graphics,
            dispatch,
            counters,
            copies,
            replicas,
            charges,
        })
    }

    pub fn matches(&self, input: &Input<'_>) -> bool {
        self.difference(input).is_none()
    }

    pub fn difference(&self, input: &Input<'_>) -> Option<usize> {
        if self.sources != input.sources
            || self.kinds.len() != input.kinds.len()
            || self.graphics.len() != input.draws.len()
        {
            return Some(20);
        }
        if !self
            .graphics
            .iter()
            .enumerate()
            .all(|(i, id)| Arc::ptr_eq(id, &input.draws[i].fixed) || id.matches(input.launch(i)))
        {
            return Some(21);
        }
        if !self
            .counters
            .iter()
            .zip(&input.entries)
            .all(|(old, entry)| match (old, counter(entry.op)) {
                (None, None) => true,
                (Some(old), Some(now)) => old.same(now),
                _ => false,
            })
        {
            return Some(22);
        }
        if self.entry != input.entry {
            return Some(23);
        }
        if self.kinds != input.kinds
            || !self.dispatch.iter().all(
                |(at, old)| matches!(input.entries[*at].op, Op::Launch(now) if old.matches(now)),
            )
            || !self.copies.iter().all(|(at, old)| {
                let now = fixed_buffers(input.entries[*at].op);
                old.len() == now.len()
                    && old
                        .iter()
                        .zip(now)
                        .all(|(old, now)| old.as_ptr() == Arc::as_ptr(now))
            })
            || !self.replicas.iter().all(|(at, [src, dst])| {
                matches!(input.entries[*at].op, Op::CopyImage(copy)
                    if src.matches(&copy.src) && dst.matches(&copy.dst))
            })
        {
            return Some(24);
        }
        None
    }
}

fn counter(op: &Op) -> Option<&Samples> {
    match op {
        Op::Launch(launch) => launch.samples.as_ref(),
        Op::SampleReport(owner, _) | Op::SampleBoundary(owner, _) => Some(owner),
        _ => None,
    }
}

fn fixed_buffers(op: &Op) -> Vec<&Arc<Buffer>> {
    match op {
        Op::Copy { src, dst, .. } => vec![&src.buffer, &dst.buffer],
        Op::Fill { dst, .. } => vec![&dst.buffer],
        _ => Vec::new(),
    }
}
