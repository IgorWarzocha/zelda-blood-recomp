/// World-clock A/B block. `rt_ab` is 1 on B and 0 on A.
///
/// Blocks repeat A, B, B, A. Before the world clock starts, the C helper reports A.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum AbBlock {
    A,
    B,
}

impl AbBlock {
    pub const CYCLE: [Self; 4] = [Self::A, Self::B, Self::B, Self::A];

    pub const fn from_cycle_index(index: u64) -> Self {
        Self::CYCLE[(index % 4) as usize]
    }
}

/// `rt_knob`: off, on, or follow the B blocks.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum Knob {
    Off,
    On,
    /// On only while the world clock is in [`AbBlock::B`].
    FollowAb,
}

impl Knob {
    /// `RT_KNOB_ON`: off stays off, on stays on, follow-ab tracks B.
    pub const fn enabled(self, block: AbBlock) -> bool {
        match self {
            Self::Off => false,
            Self::On => true,
            Self::FollowAb => matches!(block, AbBlock::B),
        }
    }
}
