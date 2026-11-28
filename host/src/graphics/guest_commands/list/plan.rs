//! Compile sealed call topology and state projections once. Draw invocations
//! retain their original procedure sites while supplying current operand values.
mod compile;
mod execute;
mod graphics;
mod operands;
mod outgoing;
mod owners;
mod source_inputs;
mod topology_trace;
mod window;
use super::*;
pub(in crate::graphics::guest_commands) use graphics::OwnedGraphicsProjection;
pub(in crate::graphics::guest_commands) use operands::LaunchOperands;
use outgoing::Outgoing;
pub(in crate::graphics::guest_commands) use owners::LocalOwners;

pub(super) struct ExecutionPlan {
    steps: Box<[Step]>,
    outgoing: Outgoing,
    draws: usize,
    other_launches: usize,
    sample_operations: usize,
    boundary_calls: usize,
    self_contained_sources: bool,
    local_analysis_ready: std::sync::atomic::AtomicBool,
}

enum Step {
    Draw {
        draw: Draw,
        site: Arc<render::DrawTemplate>,
        local: Arc<LocalOwners>,
    },
    Dispatch {
        dispatch: Dispatch,
        site: Arc<compute::Template>,
        local: Arc<LocalOwners>,
    },
    Samples {
        destination: Option<nvn::PhysicalSlice>,
    },
    Barrier {
        barrier: nvn::Barrier,
        standalone: bool,
    },
    Native(nvn::Program),
    Point(Point),
    StateBoundary {
        engine: u8,
    },
    // Real observation boundaries retain the existing child-list transaction.
    Call {
        list: Arc<List>,
        patch: Box<Context>,
    },
    // Clear and Texture consume only their retained graphics/stride projections.
    Launch {
        source: Arc<[Part]>,
        index: usize,
        local: Arc<LocalOwners>,
    },
}
