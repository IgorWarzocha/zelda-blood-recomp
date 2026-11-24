//! Native object compiler: no C instruction intermediate. Native call frames
//! use the bridge's machine ABI, with stack-bounded external tail dispatch.
mod a64;
mod admitted;
mod call_graph;
mod calls;
mod compare;
mod compiler;
mod control;
mod coverage;
mod definition;
mod discover;
mod emit;
mod fp_convert;
mod fp_emit;
mod fp_lanes;
mod fp_status_emit;
mod immediates;
mod imports;
mod indirect_thunk;
mod integer;
mod leaf;
mod lower;
mod parallel;
mod patch;
mod procedure;
mod register_effects;
mod registers;
mod reload;
mod routes;
mod scalar_extra;
mod shim;
mod slice;
mod strict_summaries;
mod suspended;
mod validate;
mod vector_int_emit;
mod vector_lane;
mod vector_memory_emit;
mod vector_reduce;
mod vector_shift_emit;
mod worker;
mod workers;
mod writeback;
pub use admitted::{NativeRegion, NativeUnit};
pub use call_graph::CallGraph;
pub use control::{Continuations, IndirectTargets};
pub use coverage::RegionCoverage;
pub use discover::{CodeSpace, discover, discover_continuations};
pub use leaf::{direct_call_targets, is_leaf};
pub use parallel::NativeEmission;
pub use patch::{Patch, Projection};
pub use procedure::Procedure;
pub use slice::SliceSite;
pub use workers::NativeJobs;

use cranelift_codegen::Context;
use cranelift_frontend::FunctionBuilderContext;
use cranelift_module::FuncId;
use cranelift_object::ObjectModule;
use indirect_thunk::IndirectThunk;
use std::{collections::BTreeMap, sync::Arc};

pub struct NativeCompiler<M = ObjectModule> {
    module: M,
    isa: cranelift_codegen::isa::OwnedTargetIsa,
    ctx: Context,
    frontend: FunctionBuilderContext,
    dispatch: FuncId,
    svc: FuncId,
    trampoline: FuncId,
    strict: Option<Arc<routes::StrictRoutes>>,
    leaf_admit: FuncId,
    leaves: Arc<BTreeMap<u64, leaf::Leaf>>,
    summaries: strict_summaries::Summaries,
    thunks: Arc<BTreeMap<u64, IndirectThunk>>,
    thunk_sites: Vec<(u64, u64, u64)>,
    source_map: Vec<NativeSourceRange>,
    capture: Option<SliceSite>,
}

/// One interval relative to the actual `cg_core_<entry>` ELF symbol.
#[derive(Clone, Copy, Debug)]
pub struct NativeSourceRange {
    pub start: u32,
    pub end: u32,
    pub guest_pc: u64,
}
