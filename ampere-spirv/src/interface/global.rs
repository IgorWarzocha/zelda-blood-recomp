//! Source address facts; runtime validates every candidate against queued owners.

/// Source-proven global memory consumer whose address originates from one
/// `c[0]` NVN SSBO descriptor slot (`Analysis::ssbo_hint_slots[hint_index]`).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SsboDirectTarget {
    /// Native byte offset of the global consumer, excluding SPH.
    pub instruction: u32,
    /// Index into `Analysis::ssbo_hint_slots` (and into the runtime `MemorySpan` hint array).
    pub hint_index: u8,
    /// True iff `UR:UR+1` is proven on all CFG paths to hold the unmodified
    /// `c[0]` SSBO base pointer and the instruction uses a 32-bit GPR index (or `RZ`),
    /// letting the fast path address `P_s + u64(imm) + u64(r_idx)` directly.
    pub direct_ur_base: bool,
}
