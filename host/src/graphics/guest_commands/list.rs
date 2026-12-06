//! Sealed lists retain original native chunks and context-sensitive launches.
//! Draws always capture live inputs. Draw-free lists may retain a native
//! variant under exactly the inherited operands and resource proofs it used.
mod native;
mod plan;
mod realization {
    //! One queue incarnation owns the live operands. Only a runnable action
    //! borrows the shared caches; its continuation never carries that loan.
    use super::super::queue::PreparationActor;
    use super::*;
    use crate::graphics::native_backend::Preparation;

    pub(in crate::graphics) struct Caches {
        pub render: render::Cache,
        pub shaders: guest_shaders::State,
    }

    pub(in crate::graphics::guest_commands) struct Realization<'a> {
        pub queue: u32,
        pub reservation: usize,
        pub samples: Option<&'a nvn::Samples>,
        pub values: &'a BTreeMap<u64, u64>,
        pub device: &'a mut Preparation,
        pub resources: &'a ReadResources,
        pub actor: &'a PreparationActor,
        pub recording_pool: &'a Arc<nvn::RecordingPool>,
        pub modes: DeviceModes,
        pub scene_enabled: bool,
    }

    impl Realization<'_> {
        pub(super) fn shader_lead(&self) -> guest_shaders::ShaderLead {
            self.actor.caches.shaders.shader_lead()
        }

        pub(super) fn caches(&self) -> &Arc<Caches> {
            &self.actor.caches
        }

        /// A shutdown checkpoint retains this continuation's cursor and inputs.
        /// It does not seal, submit, sample or release any guest operation.
        pub(in crate::graphics::guest_commands) fn frozen(&self) -> bool {
            self.actor.frozen()
        }

        pub(super) fn wait_reservation(&self) -> Option<usize> {
            None
        }

        pub(in crate::graphics::guest_commands) fn run<T>(
            &mut self,
            run: impl FnOnce(&mut Realize<'_>) -> T,
        ) -> T {
            let Caches { render, shaders } = &*self.actor.caches;
            run(&mut Realize {
                queue: self.queue,
                samples: self.samples,
                values: self.values,
                device: self.device,
                resources: self.resources,
                shaders,
                render,
                recording_pool: self.recording_pool,
                modes: self.modes,
                scene_enabled: self.scene_enabled,
            })
        }
    }

    pub(in crate::graphics::guest_commands) async fn yield_owner() {
        let mut yielded = false;
        std::future::poll_fn(|cx| {
            if std::mem::replace(&mut yielded, true) {
                std::task::Poll::Ready(())
            } else {
                cx.waker().wake_by_ref();
                std::task::Poll::Pending
            }
        })
        .await;
    }
}
pub(super) use realization::{Caches, Realization, yield_owner};
pub(super) mod procedures;
pub(in crate::graphics::guest_commands) use plan::{
    LaunchOperands, LocalOwners, OrderedStream, OwnedGraphicsProjection,
};
mod stream;
mod syncs {
    //! Immutable sync-only call structure. Admission visits no draws, bindings,
    //! native command arrays or cached variants while reserving sync instances.
    use super::{List, Part};
    use crate::graphics::guest_commands::{
        BootFault, Point,
        sync::{Kind, SyncPoint},
    };
    use std::sync::Arc;

    #[derive(Clone)]
    pub(super) struct Sequence(Option<Arc<[Entry]>>);

    enum Entry {
        Fence(SyncPoint),
        Wait(SyncPoint),
        Call(Arc<[Entry]>),
    }

    #[derive(Default)]
    pub(super) struct Builder(Vec<Entry>);

    impl Builder {
        pub(super) fn append(&mut self, part: &Part) {
            self.0.extend(match part {
                Part::Point(Point::Fence(point)) => Some(Entry::Fence(point.clone())),
                Part::Point(Point::Wait(point)) => Some(Entry::Wait(point.clone())),
                Part::Call { list, .. } => list.syncs.0.clone().map(Entry::Call),
                _ => None,
            });
        }

        pub(super) fn finish(self) -> Sequence {
            Sequence((!self.0.is_empty()).then(|| self.0.into()))
        }
    }

    impl List {
        pub(in crate::graphics::guest_commands) fn visit_syncs(
            &self,
            visit: &mut impl FnMut(Kind, &SyncPoint) -> Result<(), BootFault>,
        ) -> Result<(), BootFault> {
            let Some(sequence) = &self.syncs.0 else {
                return Ok(());
            };
            let mut levels = vec![sequence.iter()];
            while let Some(parts) = levels.last_mut() {
                match parts.next() {
                    Some(Entry::Fence(point)) => visit(Kind::Fence, point)?,
                    Some(Entry::Wait(point)) => visit(Kind::Wait, point)?,
                    Some(Entry::Call(sequence)) => levels.push(sequence.iter()),
                    None => {
                        levels.pop();
                    }
                }
            }
            Ok(())
        }
    }
}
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
    transfer::Transfer,
};
use crate::graphics::{
    guest_memory::{DescriptorCached, ReadResources},
    guest_shaders,
};
use std::{
    collections::{BTreeMap, BTreeSet, HashSet, VecDeque},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};
use stream::SpanBody;
pub(super) use stream::{Commands, Publication, Publisher};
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
    pub has_draw: bool,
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
    Samples(Option<u64>),
    Timestamp { address: u64, top: bool },
    Clear(Clear),
    Draw(Draw),
    Dispatch(Dispatch),
    Texture(Box<texture_copy::Transfer>),
    Transfer(Vec<Transfer>),
}

pub(super) struct List {
    pub(super) id: u64,
    pub sources: Box<[u64]>,
    pub device: DeviceRef,
    pub command_bytes: u64,
    pub control: Option<u64>,
    pub procedures: Option<Arc<procedures::Product>>,
    pub patch: Context,
    parts: Arc<[Part]>,
    plan: std::sync::OnceLock<Arc<plan::ExecutionPlan>>,
    executed_once: AtomicBool,
    syncs: syncs::Sequence,
    state_only: Option<Option<u8>>,
    outgoing_engine: Option<u8>,
    inline_launches: bool,
    inputs: Option<Inputs>,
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
    fn matches(
        &mut self,
        list: &List,
        inputs: &Inputs,
        incoming: &Context,
        owner: &Realize<'_>,
    ) -> bool {
        let static_list = self.native.requirements.is_static();
        if !(self.queue == owner.queue || static_list)
            || !self.modes.is_none_or(|mode| mode == owner.modes)
            || !list
                .sources
                .iter()
                .zip(&self.values)
                .all(|(address, value)| owner.values.get(address) == Some(value))
            || !(static_list || inputs.equal(incoming, &self.incoming))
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
                        self.native.span.programs.len(),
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
    span: SpanBody,
    requirements: Requirements,
    engine: Option<u8>,
    unstable: bool,
}

impl Native {
    pub(super) fn span(&self) -> &SpanBody {
        &self.span
    }
}

pub(super) struct Realize<'a> {
    pub queue: u32,
    pub samples: Option<&'a nvn::Samples>,
    pub values: &'a BTreeMap<u64, u64>,
    pub device: &'a mut crate::graphics::native_backend::Preparation,
    pub resources: &'a ReadResources,
    pub shaders: &'a guest_shaders::State,
    pub render: &'a render::Cache,
    pub recording_pool: &'a Arc<nvn::RecordingPool>,
    pub modes: DeviceModes,
    pub scene_enabled: bool,
}

pub(super) struct Summary {
    syncs: syncs::Sequence,
    inputs: Option<Inputs>,
    state_only: Option<Option<u8>>,
    outgoing_engine: Option<u8>,
    inline_launches: bool,
}

impl List {
    pub fn has_draw(&self) -> bool {
        self.inputs.is_none()
    }

    pub(super) fn can_retain_variant(&self) -> bool {
        self.inputs.is_some()
    }
}

impl Draft {
    /// The owning recorder stays locked until this summary is consumed.
    pub fn summary(&self) -> Summary {
        let mut syncs = syncs::Builder::default();
        let mut inputs = (!self.has_draw).then(Inputs::default);
        let mut state_only = Some(None);
        let mut outgoing_engine = None;
        let mut has_launch = false;
        let mut straight_line = true;
        let mut fixed = HashSet::new();
        for part in &self.parts {
            syncs.append(part);
            match part {
                Part::Point(Point::Engine(engine)) => outgoing_engine = Some(*engine),
                Part::Call { list, .. } => {
                    if let Some(engine) = list.outgoing_engine {
                        outgoing_engine = Some(engine);
                    }
                }
                _ => {}
            }
            match part {
                Part::Launch { .. } => has_launch = true,
                Part::Call { list, .. } if list.inline_launches || !list.can_retain_variant() => {
                    has_launch = true;
                }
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
            let Some(ref mut list_inputs) = inputs else {
                continue;
            };
            match part {
                Part::Launch {
                    operation, prefix, ..
                } => match operation {
                    Launch::Clear(_) if fixed.insert(Arc::as_ptr(&prefix.graphics)) => {
                        list_inputs.note_clear(&prefix.graphics);
                    }
                    Launch::Dispatch(_) => {
                        // Compute dispatches publish transient 1 MiB ReBAR `DataPublication`
                        // slices; retaining them in `List::variants` pins ReBAR VRAM pages.
                        inputs = None;
                    }
                    Launch::Texture(copy) if copy.needs_strides() => {
                        list_inputs.note_strides(prefix.strides);
                    }
                    _ => {}
                },
                Part::Call { list, prefix } => {
                    if let Some(child_inputs) = list.inputs.as_ref() {
                        list_inputs.include(child_inputs, prefix);
                    } else {
                        inputs = None;
                    }
                }
                _ => {}
            }
        }
        Summary {
            syncs: syncs.finish(),
            inputs,
            state_only,
            outgoing_engine,
            inline_launches: straight_line && has_launch,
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
            executed_once: AtomicBool::new(false),
            syncs: summary.syncs,
            state_only: summary.state_only,
            outgoing_engine: summary.outgoing_engine,
            inline_launches: summary.inline_launches,
            inputs: summary.inputs,
            variants: Default::default(),
        }
    }
}
