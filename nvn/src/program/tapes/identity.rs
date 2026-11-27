//! A tape owns its native plan once. Current entries lend operands and reprove
//! only dependencies that changed; no second per-invocation plan is materialised.
use super::plan::Kind;

pub(super) struct Identity {
    pub kinds: Vec<Kind>,
    pub sources: Vec<u32>,
    pub entry: crate::hazards::BufferScope,
    pub draws: Vec<usize>,
    pub native_draws: u64,
    pub regions: u64,
    pub gates: Vec<usize>,
    pub compares: Vec<super::super::compare_batch::Batch>,
    pub record_bytes: u64,
    pub dispatches: u64,
    pub replicas: u64,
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
            + vec_bytes(&self.draws)
            + vec_bytes(&self.gates)
            + vec_bytes(&self.compares)
            + self
                .compares
                .iter()
                .map(|batch| vec_bytes(&batch.rows))
                .sum::<usize>()
            + vec_bytes(&self.charges)) as u64
            + self
                .kinds
                .iter()
                .map(|kind| match kind {
                    Kind::NativeDraw { fixed, images, .. } => fixed.bytes() + images.bytes() as u64,
                    Kind::Draw { images, .. } => images.bytes() as u64,
                    Kind::Dispatch { fixed, .. } => fixed.operand_bytes(),
                    _ => 0,
                })
                .sum::<u64>()
    }

    /// Borrow encoding choices from the actual prior operations at a cold
    /// replacement. One changing draw cannot promote unrelated fixed draws.
    pub fn dynamic_draws(
        &self,
        entries: &[super::super::stream::Entry<'_>],
        out: &mut Vec<usize>,
    ) -> bool {
        if self.kinds.len() != entries.len() {
            return false;
        }
        let mut changed = false;
        let mut indirect_group = None;
        for (at, (kind, entry)) in self.kinds.iter().zip(entries).enumerate() {
            match (kind, entry.op) {
                (Kind::Draw { fixed, .. }, crate::commands::Op::Launch(launch)) => {
                    if let Some(fixed) = fixed {
                        indirect_group = Some(fixed);
                    }
                    if indirect_group
                        .is_some_and(|fixed| fixed.indirect() && fixed.matches_proof(launch))
                        && crate::execute::NativeDrawIdentity::eligible(launch)
                    {
                        out.push(at);
                    }
                }
                (Kind::NativeDraw { fixed, .. }, crate::commands::Op::Launch(launch)) => {
                    indirect_group = None;
                    if fixed.dynamic_operands(launch)
                        && crate::execute::NativeDrawIdentity::dynamic_supported(launch)
                    {
                        out.push(at);
                        changed = true;
                    }
                }
                _ => indirect_group = None,
            }
        }
        changed
    }

    pub fn expired(&self) -> u8 {
        self.kinds.iter().fold(0, |mask, kind| {
            mask | match kind {
                Kind::Draw { fixed, images, .. } => {
                    fixed.as_ref().map_or(0, |fixed| fixed.expired())
                        | (u8::from(images.expired()) << 4)
                }
                Kind::NativeDraw { fixed, images, .. } => {
                    u8::from(!fixed.live() || images.expired()) << 4
                }
                Kind::Dispatch { fixed, .. } => u8::from(!fixed.live()) << 4,
                Kind::Copy { owners, .. } => {
                    u8::from(owners.iter().any(|owner| owner.strong_count() == 0)) << 4
                }
                Kind::Fill { owner, .. } => u8::from(owner.strong_count() == 0) << 4,
                Kind::ImageReplica { owners, .. } => {
                    u8::from(owners.iter().any(|owner| !owner.is_live())) << 4
                }
                _ => 0,
            }
        })
    }
}
