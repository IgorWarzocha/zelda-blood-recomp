//! Fixed Vulkan operands have weak incarnation witnesses. Shader operands do not.
use super::plan::{Input, Kind};
use crate::{Error, Samples, allocation::Buffer, commands::Op, execute::GeneratedIdentity};
use std::sync::{Arc, Weak};

pub(super) struct Identity {
    kinds: Vec<Kind>,
    sources: Vec<u32>,
    entry: [u64; 4],
    graphics: Vec<GeneratedIdentity>,
    counters: Vec<Option<Samples>>,
    copies: Vec<(usize, Vec<Weak<Buffer>>)>,
    pub charges: Vec<(usize, u64)>,
}

impl Identity {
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
                    .any(|owner| owner.strong_count() == 0),
            ) << 4)
    }

    pub fn capture(input: &Input<'_>) -> Result<Self, Error> {
        let graphics: Vec<GeneratedIdentity> = (0..input.draws.len())
            .map(|i| {
                input
                    .launch(i)
                    .generated_identity()
                    .ok_or(Error::Invalid("retained tape graphics qualification"))
            })
            .collect::<Result<_, _>>()?;
        let mut charges = Vec::new();
        for identity in &graphics {
            identity.charges(&mut charges);
        }
        charges.sort_unstable_by_key(|(owner, _)| *owner);
        charges.dedup_by_key(|(owner, _)| *owner);
        let mut counters = Vec::new();
        let mut copies = Vec::new();
        for (at, entry) in input.entries.iter().enumerate() {
            counters.push(counter(entry.op).cloned());
            let owners = fixed_buffers(entry.op);
            if !owners.is_empty() {
                copies.push((at, owners.into_iter().map(Arc::downgrade).collect()));
            }
        }
        Ok(Self {
            kinds: input.kinds.clone(),
            sources: input.sources.clone(),
            entry: input.entry,
            graphics,
            counters,
            copies,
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
            .all(|(i, id)| id.matches(input.launch(i)))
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
            || !self.copies.iter().all(|(at, old)| {
                let now = fixed_buffers(input.entries[*at].op);
                old.len() == now.len()
                    && old
                        .iter()
                        .zip(now)
                        .all(|(old, now)| old.as_ptr() == Arc::as_ptr(now))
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
