//! Sealed lists retain native chunks and context-sensitive launches, not a
//! stream of SDK calls. An inherited suffix is realized once per compatible
//! incoming state and reused by both CallCommands and queue submission.
mod native;
mod plan;
mod realization;
pub(super) use realization::{Caches, Realization, yield_owner};
pub(super) mod procedures;
pub(in crate::graphics::guest_commands) use plan::{LaunchOperands, OwnedGraphicsProjection};
mod stream;
mod syncs;
mod variants;
use super::{
    BootFault, DeviceModes, DeviceRef, Point,
    bindings::Registers,
    clear::Clear,
    compute::{self, Dispatch},
    context_inputs::Inputs,
    draw_args::Draw,
    fault,
    graphics::Graphics,
    render,
    requirements::Requirements,
    texture_copy,
};
use crate::graphics::{
    guest_memory::{DescriptorCached, ReadResources},
    guest_shaders,
};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque},
    sync::{Arc, Mutex},
};
pub(super) use stream::Publisher;
use stream::{Cursor, Output};

#[derive(Clone)]
pub(super) struct Context {
    pub graphics: Arc<Graphics>,
    pub registers: Arc<Registers>,
    pub strides: texture_copy::Strides,
}

impl Default for Context {
    fn default() -> Self {
        static EMPTY: std::sync::LazyLock<Context> = std::sync::LazyLock::new(|| Context {
            graphics: Default::default(),
            registers: Default::default(),
            strides: Default::default(),
        });
        EMPTY.clone()
    }
}

type ContextKey = (*const Graphics, *const Registers, texture_copy::Strides);

impl Context {
    fn applied(&self, prefix: &Self, values: &BTreeMap<u64, u64>) -> Result<Self, BootFault> {
        let mut result = self.apply(prefix);
        if !values.is_empty() {
            Registers::resolve(&mut result.registers, values)?;
        }
        Ok(result)
    }

    fn identity(&self) -> ContextKey {
        (
            Arc::as_ptr(&self.graphics),
            Arc::as_ptr(&self.registers),
            self.strides,
        )
    }

    pub fn apply(&self, patch: &Self) -> Self {
        let mut next = self.clone();
        if !Arc::ptr_eq(&self.registers, &patch.registers)
            && !self.registers.covers(&patch.registers)
        {
            Arc::make_mut(&mut next.registers).merge(&patch.registers);
        }
        if !self.graphics.covers(&patch.graphics) {
            Arc::make_mut(&mut next.graphics).merge(&patch.graphics);
        }
        next.strides.merge(patch.strides);
        next
    }
}

#[derive(Default)]
pub(super) struct Draft {
    pub sources: BTreeSet<u64>,
    pub parts: Vec<Part>,
    pub command_bytes: u64,
    pub context: Context,
}

pub(super) enum Part {
    Barrier(nvn::Barrier),
    Native(nvn::Program),
    Call {
        list: Arc<List>,
        prefix: Context,
    },
    Launch {
        operation: Launch,
        prefix: Context,
        site: Option<Arc<render::DrawTemplate>>,
        compute_site: Option<Arc<compute::Template>>,
    },
    Point(Point),
}

pub(super) enum Launch {
    Samples(Option<nvn::PhysicalSlice>),
    Clear(Clear),
    Draw(Draw),
    Dispatch(Dispatch),
    Texture(Box<texture_copy::Transfer>),
}

pub(super) struct List {
    id: u64,
    pub sources: Box<[u64]>,
    pub device: DeviceRef,
    pub command_bytes: u64,
    pub control: Option<u64>,
    pub procedures: Option<Arc<procedures::Product>>,
    pub patch: Context,
    parts: Arc<[Part]>,
    plan: std::sync::OnceLock<Arc<plan::ExecutionPlan>>,
    syncs: syncs::Sequence,
    state_only: Option<Option<u8>>,
    inline_launches: bool,
    has_draw: bool,
    inputs: Inputs,
    // Hold the incoming context with a variant so identity comparisons cannot
    // confuse a retired allocation with a new SDK state at the same address.
    variants: Mutex<VecDeque<DescriptorCached<Variant>>>,
}

struct Variant {
    queue: u32,
    values: Box<[u64]>,
    incoming: Context,
    outgoing: Context,
    modes: Option<DeviceModes>,
    mapping: Option<u64>,
    native: Arc<Native>,
}

impl Variant {
    fn matches(&mut self, list: &List, incoming: &Context, owner: &Realize<'_>) -> bool {
        let static_list = self.native.requirements.is_static();
        if !(self.queue == owner.queue || static_list)
            || !self.modes.is_none_or(|mode| mode == owner.modes)
            || !list
                .sources
                .iter()
                .zip(&self.values)
                .all(|(address, value)| owner.values.get(address) == Some(value))
            || !(static_list || list.inputs.equal(incoming, &self.incoming))
            || !self.native.requirements.current(owner.resources)
        {
            return false;
        }
        if !static_list {
            let Some(previous) = self.mapping else {
                return false;
            };
            let revision = owner.device.mapping_revision();
            if previous != revision {
                let current = self.native.requirements.mappings_current();
                // Revoked mapping owners never become current again. Remember
                // both outcomes, so unchanged epochs neither rescan nor relog.
                self.mapping = current.then_some(revision);
                platform::frame_trace::event(
                    "nvn_list_mapping_revision",
                    format_args!(
                        "list={} previous={previous} revision={revision} current={current} owners={} programs={}",
                        list as *const List as usize,
                        self.native.requirements.mapping_count(),
                        self.native.programs.len(),
                    ),
                );
                if !current {
                    return false;
                }
            }
        }
        true
    }
}

#[derive(Default)]
pub(super) struct Native {
    pub programs: Vec<nvn::Program>,
    pub points: Vec<(usize, Point)>,
    requirements: Requirements,
    engine: Option<u8>,
    unstable: bool,
}

pub(super) struct Realize<'a> {
    pub queue: u32,
    pub samples: Option<&'a nvn::Samples>,
    pub values: &'a BTreeMap<u64, u64>,
    pub device: &'a mut crate::graphics::native_backend::Preparation,
    pub resources: &'a ReadResources,
    pub shaders: &'a mut guest_shaders::State,
    pub render: &'a mut render::Cache,
    pub recording_pool: &'a Arc<nvn::RecordingPool>,
    pub modes: DeviceModes,
    pub scene_enabled: bool,
}

pub(super) struct Summary {
    syncs: syncs::Sequence,
    inputs: Inputs,
    state_only: Option<Option<u8>>,
    inline_launches: bool,
    has_draw: bool,
}

impl Draft {
    /// The owning recorder stays locked until this summary is consumed.
    pub fn summary(&self) -> Summary {
        let syncs = syncs::Sequence::new(&self.parts);
        let mut inputs = Inputs::default();
        let mut state_only = Some(None);
        let mut has_launch = false;
        let mut has_draw = false;
        let mut straight_line = true;
        let mut fixed = HashSet::new();
        let mut programmable = HashSet::new();
        for part in &self.parts {
            has_draw |= matches!(
                part,
                Part::Launch {
                    operation: Launch::Draw(_),
                    ..
                }
            ) || matches!(part, Part::Call { list, .. } if list.has_draw);
            match part {
                Part::Launch { .. } => has_launch = true,
                Part::Call { list, .. } if list.inline_launches => has_launch = true,
                Part::Point(Point::Engine(_)) | Part::Barrier(_) => {}
                Part::Call { list, .. } if list.state_only.is_some() => {}
                _ => straight_line = false,
            }
            state_only = state_only.and_then(|prior| {
                let engine = match part {
                    Part::Point(Point::Engine(engine)) => Some(*engine),
                    Part::Call { list, .. } => list.state_only?,
                    _ => return None,
                };
                (prior.is_none() || engine.is_none() || prior == engine).then_some(prior.or(engine))
            });
            match part {
                Part::Launch {
                    operation, prefix, ..
                } => {
                    let (draw, clear, stages) = match operation {
                        Launch::Samples(_) => (false, false, 0),
                        Launch::Draw(d) if d.topology.is_none() => (true, false, 0xc2),
                        Launch::Draw(_) => (true, false, 0x1f),
                        Launch::Clear(_) => (false, true, 0),
                        Launch::Dispatch(_) => (false, false, 0x20),
                        Launch::Texture(copy) => {
                            if copy.needs_strides() {
                                inputs.note_strides(prefix.strides);
                            }
                            (false, false, 0)
                        }
                    };
                    let fixed_needed =
                        (draw || clear) && fixed.insert((Arc::as_ptr(&prefix.graphics), draw));
                    let stages = if stages != 0
                        && programmable.insert((Arc::as_ptr(&prefix.registers), stages))
                    {
                        stages
                    } else {
                        0
                    };
                    inputs.note(draw && fixed_needed, clear && fixed_needed, stages, prefix);
                }
                Part::Call { list, prefix } => inputs.include(&list.inputs, prefix),
                _ => {}
            }
        }
        Summary {
            syncs,
            inputs,
            state_only,
            inline_launches: straight_line && has_launch,
            has_draw,
        }
    }

    pub fn finish(
        self,
        id: u64,
        device: DeviceRef,
        control: Option<u64>,
        summary: Summary,
        procedures: Option<Arc<procedures::Product>>,
    ) -> List {
        List {
            id,
            sources: self.sources.into_iter().collect(),
            device,
            control,
            procedures,
            command_bytes: self.command_bytes,
            patch: self.context,
            parts: self.parts.into(),
            plan: Default::default(),
            syncs: summary.syncs,
            state_only: summary.state_only,
            inline_launches: summary.inline_launches,
            has_draw: summary.has_draw,
            inputs: summary.inputs,
            variants: Default::default(),
        }
    }
}
