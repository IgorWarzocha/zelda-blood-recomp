//! Sealed lists retain native chunks and context-sensitive launches, not a
//! stream of SDK calls. An inherited suffix is realized once per compatible
//! incoming state and reused by both CallCommands and queue submission.
mod encode;
mod pending;
use super::{
    BootFault, DeviceModes, DeviceRef, Point, bindings::Registers, clear::Clear, compute::Dispatch,
    context_inputs::Inputs, draw_args::Draw, fault, graphics::Graphics, render,
    requirements::Requirements, texture_copy,
};
use crate::graphics::{
    guest_memory::{DescriptorCached, Resources},
    guest_shaders,
};
pub(super) use pending::Pending;
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque},
    sync::{Arc, Mutex},
};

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
    Barrier,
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
    Texture(Box<texture_copy::Transfer>),
}

pub(super) struct List {
    pub sources: Box<[u64]>,
    pub device: DeviceRef,
    pub command_bytes: u64,
    pub control: Option<u64>,
    pub patch: Context,
    parts: Box<[Part]>,
    state_only: Option<Option<u8>>,
    single_launch: bool,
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
    mapping: u64,
    native: Arc<Native>,
}

impl Variant {
    fn matches(&self, list: &List, incoming: &Context, owner: &Realize<'_>) -> bool {
        let static_list = self.native.requirements.is_static();
        (self.queue == owner.queue || static_list)
            && self.modes.is_none_or(|mode| mode == owner.modes)
            && list
                .sources
                .iter()
                .zip(&self.values)
                .all(|(address, value)| owner.values.get(address) == Some(value))
            && (static_list
                || (self.mapping == owner.device.mapping_revision()
                    && list.inputs.equal(incoming, &self.incoming)))
            && self.native.requirements.current(owner.resources)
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
    pub device: &'a mut nvn::Device,
    pub resources: &'a mut Resources,
    pub shaders: &'a mut guest_shaders::State,
    pub render: &'a mut render::Cache,
    pub recording_pool: &'a nvn::RecordingPool,
    pub modes: DeviceModes,
    pub scene_enabled: bool,
}

impl Draft {
    pub fn finish(self, device: DeviceRef, control: Option<u64>) -> List {
        let mut inputs = Inputs::default();
        let mut state_only = Some(None);
        let mut launches = 0usize;
        let mut straight_line = true;
        let mut fixed = HashSet::new();
        let mut programmable = HashSet::new();
        for part in &self.parts {
            match part {
                Part::Launch { .. } => launches += 1,
                Part::Point(Point::Engine(_)) | Part::Barrier => {}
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
                Part::Launch { operation, prefix } => {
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
        List {
            sources: self.sources.into_iter().collect(),
            device,
            control,
            command_bytes: self.command_bytes,
            patch: self.context,
            parts: self.parts.into_boxed_slice(),
            state_only,
            single_launch: straight_line && launches == 1,
            inputs,
            variants: Default::default(),
        }
    }
}

impl Native {
    fn encode(
        &mut self,
        operation: &Launch,
        context: &Context,
        owner: &mut Realize<'_>,
        pending: &mut Option<nvn::Recording>,
    ) -> Result<(), BootFault> {
        let recording = pending.get_or_insert_with(|| owner.device.begin_recording());
        self.requirements.contextual();
        match operation {
            Launch::Samples(dst) => {
                let samples = owner
                    .samples
                    .ok_or_else(|| fault("NVN samples passed needs precise occlusion queries"))?;
                owner
                    .device
                    .record(recording, |r| match dst {
                        Some(dst) => samples.report(r, dst),
                        None => samples.reset(r),
                    })
                    .map_err(fault)?;
            }
            Launch::Clear(clear) => {
                self.requirements.modes(owner.modes)?;
                clear.record(&context.graphics, owner.modes, owner.device, recording)?;
            }
            Launch::Draw(draw) => {
                self.requirements.modes(owner.modes)?;
                let scene = owner.render.record(
                    *draw,
                    &context.graphics,
                    &context.registers,
                    owner.modes,
                    owner.shaders,
                    owner.resources,
                    owner.device,
                    recording,
                    &mut self.requirements,
                    owner.scene_enabled,
                    owner.samples,
                    owner.recording_pool,
                )?;
                match scene {
                    Some(render::SceneDraw::Before { marker, draw }) => {
                        self.flush(owner, pending)?;
                        self.point(self.programs.len(), &Point::Scene(marker));
                        *pending = Some(draw);
                    }
                    Some(render::SceneDraw::After(marker)) => {
                        self.flush(owner, pending)?;
                        self.point(self.programs.len(), &Point::Scene(marker));
                    }
                    None => {}
                }
            }
            Launch::Dispatch(dispatch) => {
                let marker = dispatch.encode(
                    &context.registers,
                    owner.shaders,
                    owner.resources,
                    owner.device,
                    recording,
                    &mut self.requirements,
                    owner.scene_enabled,
                    owner.recording_pool,
                )?;
                if let Some(marker) = marker {
                    self.flush(owner, pending)?;
                    self.point(self.programs.len(), &Point::Scene(marker));
                }
            }
            Launch::Texture(copy) => copy.encode(owner.device, recording, context.strides)?,
        }
        Ok(())
    }

    fn append(&mut self, child: &Self) -> Result<(), BootFault> {
        self.unstable |= child.unstable;
        let offset = self.programs.len();
        for (at, point) in &child.points {
            self.point(at + offset, point);
        }
        self.programs.extend_from_slice(&child.programs);
        self.requirements.include(&child.requirements)
    }

    fn point(&mut self, at: usize, point: &Point) {
        if let Point::Engine(engine) = point {
            if self.engine == Some(*engine) {
                return;
            }
            self.engine = Some(*engine);
        }
        self.points.push((at, point.clone()));
    }

    fn flush(
        &mut self,
        owner: &Realize<'_>,
        pending: &mut Option<nvn::Recording>,
    ) -> Result<(), BootFault> {
        if let Some(pending) = pending.take() {
            if matches!(pending.pipelines_ready(), Ok(true)) {
                let source = owner
                    .device
                    .finish_retained(pending, owner.recording_pool)
                    .map_err(fault)?;
                self.programs.push(source);
            } else {
                self.point(
                    self.programs.len(),
                    &Point::Pipeline(Arc::new(Pending::new(pending))),
                );
            }
        }
        Ok(())
    }
}

impl List {
    pub fn realize(
        &self,
        incoming: &Context,
        owner: &mut Realize<'_>,
    ) -> Result<(Arc<Native>, Context), BootFault> {
        {
            let mut variants = self
                .variants
                .lock()
                .map_err(|_| fault("poisoned native list variants"))?;
            for variant in &mut *variants {
                let hit = variant.with_mut(|entry| {
                    entry.matches(self, incoming, owner).then(|| {
                        let outgoing = if incoming.identity() == entry.incoming.identity() {
                            Ok(entry.outgoing.clone())
                        } else {
                            incoming.applied(&self.patch, owner.values)
                        };
                        outgoing.map(|outgoing| (entry.native.clone(), outgoing))
                    })
                });
                if let Some(hit) = hit.flatten() {
                    return hit;
                }
            }
        }
        let mut native = Native::default();
        let mut pending = None;
        self.encode_parts(incoming, owner, &mut native, &mut pending)?;
        native.flush(owner, &mut pending)?;
        if native.programs.len() >= 128 && std::env::var_os("ZELDA_NVN_PREFLIGHT_ALIASES").is_some()
        {
            let mut kinds = [0usize; 6];
            for part in &self.parts {
                kinds[match part {
                    Part::Barrier => 0,
                    Part::Native(_) => 1,
                    Part::Call { list, .. } if list.state_only.is_some() => 2,
                    Part::Call { .. } => 3,
                    Part::Launch { .. } => 4,
                    Part::Point(_) => 5,
                }] += 1;
            }
            eprintln!(
                "nvn.list_shape programs={} points={} barrier_native_statecall_call_launch_point={kinds:?}",
                native.programs.len(),
                native.points.len()
            );
        }
        let modes = native.requirements.modes;
        let native = Arc::new(native);
        let outgoing = incoming.applied(&self.patch, owner.values)?;
        if native.unstable {
            return Ok((native, outgoing));
        }
        let mut variants = self
            .variants
            .lock()
            .map_err(|_| fault("poisoned native list variants"))?;
        let variant = Variant {
            queue: owner.queue,
            values: self.sources.iter().map(|a| owner.values[a]).collect(),
            incoming: incoming.clone(),
            outgoing: outgoing.clone(),
            mapping: owner.device.mapping_revision(),
            modes,
            native: native.clone(),
        };
        variants.push_front(DescriptorCached::new(
            variant,
            native.requirements.descriptor_witnesses(),
        ));
        variants.truncate(4);
        Ok((native, outgoing))
    }
}
