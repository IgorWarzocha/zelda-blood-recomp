//! Fixed Vulkan operands have weak incarnation witnesses. Shader operands do not.
use super::plan::{Input, Kind};
use crate::{
    Error,
    allocation::Buffer,
    commands::Op,
    execute::{DispatchIdentity, GeneratedIdentity},
};
use std::sync::{Arc, Weak};

pub(super) struct Identity {
    // Counter IDs remain pinned by Facts.samples: query slots own draw
    // counters, and leading observations own every report/reset counter.
    kinds: Vec<Kind>,
    sources: Vec<u32>,
    entry: [u64; 4],
    graphics: Vec<Arc<GeneratedIdentity>>,
    dispatch: Vec<(usize, DispatchIdentity)>,
    transfers: Vec<(usize, TransferOwners)>,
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
            + vec_bytes(&self.transfers)
            + vec_bytes(&self.replicas)
            + vec_bytes(&self.charges)
            + self
                .kinds
                .iter()
                .map(|kind| match kind {
                    Kind::Draw { images, .. } => vec_bytes(images),
                    _ => 0,
                })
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
                self.transfers.iter().any(|(_, owners)| !owners.live())
                    || self.dispatch.iter().any(|(_, dispatch)| !dispatch.live())
                    || self
                        .replicas
                        .iter()
                        .flat_map(|(_, images)| images)
                        .any(|image| !image.is_live()),
            ) << 4)
    }

    pub fn capture(input: &Input<'_>) -> Result<Self, Error> {
        let graphics: Vec<_> = input
            .region_draws()
            .map(|i| input.launch(i).generated_identity().unwrap().clone())
            .collect();
        let mut charges = Vec::new();
        for identity in &graphics {
            identity.charges(&mut charges);
        }
        charges.sort_unstable_by_key(|(owner, _)| *owner);
        charges.dedup_by_key(|(owner, _)| *owner);
        let mut transfers = Vec::new();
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
            if let Some(owners) = TransferOwners::capture(entry.op) {
                transfers.push((at, owners));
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
            transfers,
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
            || self.graphics.len() as u64 != input.regions
        {
            return Some(20);
        }
        if !self
            .graphics
            .iter()
            .zip(input.region_draws())
            .all(|(id, i)| id.matches_proof(input.launch(i)))
        {
            return Some(21);
        }
        if self.entry != input.entry {
            return Some(23);
        }
        if self.kinds != input.kinds
            || !self.dispatch.iter().all(
                |(at, old)| matches!(input.entries[*at].op, Op::Launch(now) if old.matches(now)),
            )
            || !self
                .transfers
                .iter()
                .all(|(at, owners)| owners.matches(input.entries[*at].op))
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

enum TransferOwners {
    Copy {
        src: Weak<Buffer>,
        dst: Weak<Buffer>,
    },
    Fill(Weak<Buffer>),
}

impl TransferOwners {
    fn capture(op: &Op) -> Option<Self> {
        match op {
            Op::Copy { src, dst, .. } => Some(Self::Copy {
                src: Arc::downgrade(&src.buffer),
                dst: Arc::downgrade(&dst.buffer),
            }),
            Op::Fill { dst, .. } => Some(Self::Fill(Arc::downgrade(&dst.buffer))),
            _ => None,
        }
    }

    fn live(&self) -> bool {
        match self {
            Self::Copy { src, dst } => src.strong_count() != 0 && dst.strong_count() != 0,
            Self::Fill(dst) => dst.strong_count() != 0,
        }
    }

    fn matches(&self, op: &Op) -> bool {
        let same = |old: &Weak<Buffer>, live: &Arc<Buffer>| old.as_ptr() == Arc::as_ptr(live);
        match (self, op) {
            (
                Self::Copy { src, dst },
                Op::Copy {
                    src: live_src,
                    dst: live_dst,
                    ..
                },
            ) => same(src, &live_src.buffer) && same(dst, &live_dst.buffer),
            (Self::Fill(dst), Op::Fill { dst: live_dst, .. }) => same(dst, &live_dst.buffer),
            _ => false,
        }
    }
}
