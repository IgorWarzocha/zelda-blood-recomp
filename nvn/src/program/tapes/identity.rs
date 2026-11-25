//! A tape owns its native plan once. Current entries lend operands and reprove
//! only dependencies that changed; no second per-invocation plan is materialised.
use super::plan::Kind;

pub(super) struct Identity {
    pub kinds: Vec<Kind>,
    pub sources: Vec<u32>,
    pub entry: [u64; 4],
    pub draws: Vec<usize>,
    pub regions: u64,
    pub gates: Vec<usize>,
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
            + vec_bytes(&self.charges)) as u64
    }

    pub fn live(&self) -> bool {
        self.expired() == 0
    }

    pub fn expired(&self) -> u8 {
        self.kinds.iter().fold(0, |mask, kind| {
            mask | match kind {
                Kind::Draw { fixed, images, .. } => {
                    fixed.as_ref().map_or(0, |fixed| fixed.expired())
                        | (u8::from(images.strong_count() == 0) << 4)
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
