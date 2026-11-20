//! Sealed lists retain native chunks and context-sensitive launches, not a
//! stream of SDK calls. An inherited suffix is realized once per compatible
//! incoming state and reused by both CallCommands and queue submission.
use super::{
    BootFault, DeviceModes, DeviceRef, Point, bindings::Registers, clear::Clear, compute::Dispatch,
    context_inputs::Inputs, draw_args::Draw, fault, graphics::Graphics, render,
    requirements::Requirements, texture_copy,
};
use crate::graphics::{guest_memory::Resources, guest_shaders};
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
    inputs: Inputs,
    // Hold the incoming context with a variant so identity comparisons cannot
    // confuse a retired allocation with a new SDK state at the same address.
    variants: Mutex<VecDeque<Variant>>,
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
    pub modes: DeviceModes,
    pub scene_enabled: bool,
}

impl Draft {
    pub fn finish(self, device: DeviceRef, control: Option<u64>) -> List {
        let mut inputs = Inputs::default();
        let mut state_only = Some(None);
        let mut fixed = HashSet::new();
        let mut programmable = HashSet::new();
        for part in &self.parts {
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
                )?;
                match scene {
                    Some(render::SceneDraw::Before { marker, draw }) => {
                        self.flush(owner.device, pending)?;
                        self.point(self.programs.len(), &Point::Scene(marker));
                        *pending = Some(draw);
                    }
                    Some(render::SceneDraw::After(marker)) => {
                        self.flush(owner.device, pending)?;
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
                )?;
                if let Some(marker) = marker {
                    self.flush(owner.device, pending)?;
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
        device: &nvn::Device,
        pending: &mut Option<nvn::Recording>,
    ) -> Result<(), BootFault> {
        if let Some(pending) = pending.take() {
            self.programs.push(device.finish(pending).map_err(fault)?);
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
            let variants = self
                .variants
                .lock()
                .map_err(|_| fault("poisoned native list variants"))?;
            if let Some(hit) = variants.iter().find(|entry| {
                (entry.queue == owner.queue || entry.native.requirements.is_static())
                    && entry.modes.is_none_or(|mode| mode == owner.modes)
                    && self
                        .sources
                        .iter()
                        .zip(&entry.values)
                        .all(|(address, value)| owner.values.get(address) == Some(value))
                    && (entry.native.requirements.is_static()
                        || (entry.mapping == owner.device.mapping_revision()
                            && self.inputs.equal(incoming, &entry.incoming)))
                    && entry.native.requirements.current(owner.resources)
            }) {
                let outgoing = if incoming.identity() == hit.incoming.identity() {
                    hit.outgoing.clone()
                } else {
                    incoming.applied(&self.patch, owner.values)?
                };
                return Ok((hit.native.clone(), outgoing));
            }
        }
        let mut native = Native::default();
        let mut pending = None;
        let mut resolved = HashMap::new();
        let mut resolve = |prefix: &Context| -> Result<Context, BootFault> {
            use std::collections::hash_map::Entry;
            Ok(match resolved.entry(prefix.identity()) {
                Entry::Occupied(entry) => entry.into_mut(),
                Entry::Vacant(entry) => entry.insert(incoming.applied(prefix, owner.values)?),
            }
            .clone())
        };
        let mut parts = self.parts.iter().peekable();
        while let Some(part) = parts.next() {
            match part {
                Part::Barrier => {
                    if pending.is_none()
                        && !matches!(parts.peek(), Some(Part::Launch { .. } | Part::Barrier))
                    {
                        native
                            .programs
                            .push(owner.device.barrier_program().map_err(fault)?);
                    } else {
                        pending
                            .get_or_insert_with(|| owner.device.begin_recording())
                            .barrier();
                    }
                }
                Part::Native(program) => {
                    native.flush(owner.device, &mut pending)?;
                    native.programs.push(program.clone());
                }
                Part::Point(point) => {
                    if matches!(point, Point::Engine(engine) if native.engine == Some(*engine)) {
                        continue;
                    }
                    native.flush(owner.device, &mut pending)?;
                    native.point(native.programs.len(), point);
                }
                Part::Call { list, prefix } => {
                    // A state-only call with no ordering transition does not end
                    // its caller's Vulkan recording. The following launch already
                    // carries the called list's outgoing graphics/register state.
                    if !list
                        .state_only
                        .is_some_and(|engine| engine.is_none() || engine == native.engine)
                    {
                        native.flush(owner.device, &mut pending)?;
                    }
                    let context = resolve(prefix)?;
                    let (child, _) = list.realize(&context, owner)?;
                    native.append(&child)?;
                }
                Part::Launch { operation, prefix } => {
                    let context = &resolve(prefix)?;
                    let condition = context.graphics.condition.flatten().filter(|_| {
                        context.graphics.render_enable != Some(false)
                            && match operation {
                                Launch::Draw(d) => !d.empty(),
                                Launch::Clear(_) => true,
                                _ => false,
                            }
                    });
                    if let Some(test) = condition {
                        native.flush(owner.device, &mut pending)?;
                        let mut body = Native::default();
                        let mut draw = None;
                        if let Err(error) = body
                            .encode(operation, context, owner, &mut draw)
                            .and_then(|()| body.flush(owner.device, &mut draw))
                        {
                            // A disabled draw does not consume its inputs. Raise the
                            // preparation failure only on entry to this branch.
                            body = Native::default();
                            body.unstable = true;
                            body.point(0, &Point::Failure(Arc::new(error)));
                        }
                        native.requirements.contextual();
                        native.point(
                            native.programs.len(),
                            &Point::Conditional {
                                test,
                                programs: body.programs.len(),
                                points: body.points.len(),
                            },
                        );
                        native.append(&body)?;
                    } else {
                        native.encode(operation, context, owner, &mut pending)?;
                    }
                }
            }
        }
        native.flush(owner.device, &mut pending)?;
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
        variants.push_front(Variant {
            queue: owner.queue,
            values: self.sources.iter().map(|a| owner.values[a]).collect(),
            incoming: incoming.clone(),
            outgoing: outgoing.clone(),
            mapping: owner.device.mapping_revision(),
            modes,
            native: native.clone(),
        });
        variants.truncate(4);
        Ok((native, outgoing))
    }
}
