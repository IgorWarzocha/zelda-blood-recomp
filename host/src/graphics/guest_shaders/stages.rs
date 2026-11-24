//! Prepare native stages from ordered procedure invocations.
use super::{
    descriptors::Descriptors,
    pools::{Catalogues, CheckedView, Pools},
    resident::{StableCache, StagePacket},
    roots::Window,
    *,
};
use crate::graphics::guest_memory::{DescriptorCached, DescriptorScope, DescriptorWitness};

mod materials;
mod scalars;
mod selection;
mod template;
mod totals;
pub(in crate::graphics) use template::{
    StageInvocation, StageInvocationRequest, StagePackets, StageProcedure, StageProcedures,
    StageSite, StageTemplate,
};

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct RootWords {
    pub flags: u32,
    pub alpha_reference: u32,
    pub first_mesh_group: u32,
}

#[derive(Default)]
pub(super) struct Cache {
    selections: materials::Selections,
    catalogues: Catalogues,
    pointers: crate::graphics::guest_memory::PointerHistory,
    scalar_programs: scalars::Programs,
    templates: template::Registry,
    requests: u64,
}
