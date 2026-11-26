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
    collections::{BTreeMap, BTreeSet, HashMap, VecDeque},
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
    parts: Vec<Part>,
    pub cells: Vec<procedures::Cell>,
    structure: Structure,
    syncs: syncs::Recording,
    pub command_bytes: u64,
    pub context: Context,
}

pub(super) enum Part {
    Barrier(nvn::Barrier),
    Native(nvn::Program),
    Call { list: Arc<List>, prefix: Context },
    Launch { operation: Launch, prefix: Context },
    Point(Point),
}

pub(super) enum Launch {
    Samples(Option<nvn::PhysicalSlice>),
    Clear(Clear),
    Draw(Draw),
    Dispatch(Dispatch),
    Texture(Arc<texture_copy::Transfer>),
}

pub(super) struct List {
    pub sources: Box<[u64]>,
    pub device: DeviceRef,
    pub command_bytes: u64,
    pub control: Option<u64>,
    pub procedures: Option<Arc<procedures::Product>>,
    pub patch: Context,
    parts: Vec<Part>,
    plan: std::sync::OnceLock<Arc<plan::ExecutionPlan>>,
    syncs: syncs::Sequence,
    structure: Structure,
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
            || !(static_list
                || list
                    .structure
                    .inputs
                    .as_ref()
                    .is_some_and(|inputs| inputs.equal(incoming, &self.incoming)))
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
    pub(super) requirements: Requirements,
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

/// Facts composed at the original command position. Only non-draw lists can
/// own a native variant; shader and clear inputs are qualified by that owner.
struct Structure {
    state_only: Option<Option<u8>>,
    straight_line: bool,
    has_launch: bool,
    inputs: Option<Inputs>,
}

impl Default for Structure {
    fn default() -> Self {
        Self {
            state_only: Some(None),
            straight_line: true,
            has_launch: false,
            inputs: Some(Inputs::default()),
        }
    }
}

impl Structure {
    fn inline_launches(&self) -> bool {
        self.straight_line && self.has_launch
    }

    fn append(&mut self, part: &Part) {
        let state = match part {
            Part::Launch { operation, prefix } => {
                self.has_launch = true;
                if matches!(operation, Launch::Draw(_)) {
                    self.inputs = None;
                } else if let Some(inputs) = &mut self.inputs {
                    match operation {
                        Launch::Clear(_) => inputs.clear(&prefix.graphics),
                        Launch::Dispatch(_) => inputs.dispatch(prefix),
                        Launch::Texture(copy) if copy.needs_strides() => {
                            inputs.note_strides(prefix.strides)
                        }
                        _ => {}
                    }
                }
                None
            }
            Part::Call { list, prefix } => {
                let child = &list.structure;
                if let Some(child_inputs) = &child.inputs {
                    if let Some(inputs) = &mut self.inputs {
                        inputs.include(child_inputs, prefix);
                    }
                } else {
                    self.inputs = None;
                }
                self.has_launch |= child.inline_launches();
                self.straight_line &= child.inline_launches() || child.state_only.is_some();
                child.state_only
            }
            Part::Point(Point::Engine(engine)) => Some(Some(*engine)),
            Part::Barrier(_) => None,
            _ => {
                self.straight_line = false;
                None
            }
        };
        self.state_only = self.state_only.and_then(|prior| {
            let engine = state?;
            (prior.is_none() || engine.is_none() || prior == engine).then_some(prior.or(engine))
        });
    }
}

impl Draft {
    pub fn position(&self) -> usize {
        self.parts.len()
    }

    pub fn push(&mut self, part: Part) {
        self.structure.append(&part);
        self.syncs.append(&part);
        self.parts.push(part);
    }

    pub fn finish(
        self,
        device: DeviceRef,
        control: Option<u64>,
        procedures: Option<Arc<procedures::Product>>,
    ) -> List {
        List {
            sources: self.sources.into_iter().collect(),
            device,
            control,
            procedures,
            command_bytes: self.command_bytes,
            patch: self.context,
            parts: self.parts,
            plan: Default::default(),
            syncs: self.syncs.finish(),
            structure: self.structure,
            variants: Default::default(),
        }
    }
}
