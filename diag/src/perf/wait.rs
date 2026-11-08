/// `PERF_N` in `runtime/host.h`.
pub const WAIT_KINDS: usize = 7;

/// Render-thread wait kind, in `PERF_PACE` .. `PERF_ASTC` order.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
#[repr(u8)]
pub enum WaitKind {
    /// `PERF_PACE`
    Pace = 0,
    /// `PERF_FENCE`
    Fence = 1,
    /// `PERF_DRAIN`
    Drain = 2,
    /// `PERF_PIPE`
    Pipeline = 3,
    /// `PERF_XLATE`
    Translate = 4,
    /// `PERF_TEX`
    Texture = 5,
    /// `PERF_ASTC`
    Astc = 6,
}

impl WaitKind {
    pub const ALL: [Self; WAIT_KINDS] = [
        Self::Pace,
        Self::Fence,
        Self::Drain,
        Self::Pipeline,
        Self::Translate,
        Self::Texture,
        Self::Astc,
    ];

    pub const fn index(self) -> usize {
        self as usize
    }
}

const _: () = assert!(WaitKind::ALL.len() == WAIT_KINDS);
const _: () = assert!(WaitKind::Astc as usize + 1 == WAIT_KINDS);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discriminants_follow_host_h() {
        assert_eq!(WaitKind::Pace as u8, 0);
        assert_eq!(WaitKind::Fence as u8, 1);
        assert_eq!(WaitKind::Drain as u8, 2);
        assert_eq!(WaitKind::Pipeline as u8, 3);
        assert_eq!(WaitKind::Translate as u8, 4);
        assert_eq!(WaitKind::Texture as u8, 5);
        assert_eq!(WaitKind::Astc as u8, 6);
    }
}
