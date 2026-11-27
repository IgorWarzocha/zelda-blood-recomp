use super::{
    CBUF_COUNT, ConstantUse, GlobalRoot, ImageHandleSource, ImageUse, IndexedGlobalRoot,
    ProgramInfo,
};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Analysis {
    pub program: ProgramInfo,
    pub operand_layout: std::sync::Arc<super::OperandLayout>,
    /// Original logical inputs, including CPU resource and pointer selection.
    pub constants: Vec<ConstantUse>,
    /// Source-owned physical requirements after native draw-input lowering.
    pub native_constants: Vec<ConstantUse>,
    /// C1 extent required by the retained qualified source plan, when available.
    pub qualified_constant_bytes: Option<u32>,
    pub first_instance_constant: bool,
    /// Physical may-read mask for compute C0 group words after builtin lowering.
    pub compute_group_reads: u8,
    pub mesh_group_reads: u8, // May-read mask for graphics C0 words at 0x8e0, 0x8e4, 0x8e8, 0x8f0.
    /// Source-owned union of fixed logical reads. None is unconsumed or unknown/indexed.
    pub constant_read_ranges: [Option<std::sync::Arc<[std::ops::Range<u32>]>>; CBUF_COUNT],
    pub images: Vec<ImageUse>,
    /// Complete register producers; runtime still proves current queued inputs,
    /// singleton values and disjointness from this operation's writes.
    pub image_handle_sources: Vec<ImageHandleSource>,
    pub global_access: u32,
    /// Proven constant-bank pointer origins. These do not assert execution or
    /// allocation extent: runtime admission requires actual coherent owners.
    pub global_roots: Vec<GlobalRoot>,
    /// Source-proven indexed CB64 pointer-table candidates. Runtime expansion
    /// is bounded by the actual queued bank's logical byte extent, not RAM.
    pub indexed_global_roots: Vec<IndexedGlobalRoot>,
    /// At least one consumer lacks exhaustive source address coverage.
    /// Bound resources remain valid; this is not permission to map RAM.
    pub unresolved_global: bool,
    /// Access classes with unknown alternatives after final CFG convergence.
    /// Runtime expression, authority or allocation-bound failures add fallback.
    pub unresolved_global_access: u32,
}
