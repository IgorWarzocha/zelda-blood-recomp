//! Persistent worker pool that overlaps draw and dispatch preparation with
//! sequential direct `VkCommandBuffer` encoding.
use super::{
    BootFault,
    draw_args::Draw,
    executor::draw_launch,
    fault,
    graphics::Graphics,
    render::{self, OriginOperands, PreparedDraw, Rates, StageSet, VertexLayout},
};
use crate::graphics::{
    guest_memory::{DescriptorPool, ReadOwners},
    guest_shaders::{self, RootWords, StagePacket, StageTemplate},
    native_backend::DeviceModes,
    native_scene::Dispatch,
};
use platform::fast_hash::FastHashMap;
use shader::native as n;
use std::{
    collections::VecDeque,
    sync::{Arc, Condvar, Mutex},
    thread::JoinHandle,
};

const PREP_WORKERS: usize = 4;

pub(super) struct DrawPrepTask {
    pub draw: Draw,
    pub graphics: Arc<Graphics>,
    pub sources: [Option<Arc<n::Source>>; 4],
    pub bindings: [Option<guest_shaders::Bindings>; 4],
    pub texture_pool: Option<DescriptorPool>,
    pub base_words: RootWords,
    pub alpha_test: bool,
    pub initial: usize,
    pub mesh: bool,
    pub retain_storage: bool,
}

pub(super) struct PrepBatchCtx {
    pub shaders: Arc<guest_shaders::State>,
    pub render: Arc<render::Cache>,
    pub prep: nvn::Preparation,
    pub read_owners: Arc<ReadOwners>,
    pub modes: DeviceModes,
    pub scene_enabled: bool,
}

pub(super) enum Task {
    Draw(DrawPrepTask),
    Dispatch {
        template: Arc<StageTemplate>,
        bindings: guest_shaders::Bindings,
        texture_pool: Option<DescriptorPool>,
        words: RootWords,
        args: DispatchArgs,
    },
}

#[derive(Clone, Copy)]
pub(super) enum DispatchArgs {
    Direct([u32; 3]),
    Indirect(u64),
}

pub(super) struct PreparedDispatch {
    pub stage: Arc<StagePacket>,
    pub pipeline: nvn::Pipeline,
    pub packet: nvn::ShaderPacket,
    pub args: Dispatch,
}

enum Prepared {
    Draw(PreparedDraw),
    Dispatch(PreparedDispatch),
}

type SubChunkOutput = Vec<Result<Prepared, BootFault>>;

type SlotResult = Arc<(Mutex<Option<SubChunkOutput>>, Condvar)>;

struct SubChunkJob {
    ctx: Arc<PrepBatchCtx>,
    tasks: Vec<Task>,
    slot: SlotResult,
}

#[derive(Default)]
struct WorkerCache {
    templates: FastHashMap<(usize, usize), Arc<StageTemplate>>,
    cached_layout: Option<Arc<VertexLayout>>,
    rates: Rates,
}

#[derive(Default)]
struct PoolQueue {
    jobs: VecDeque<SubChunkJob>,
    shutdown: bool,
}

pub(super) struct PrepPool {
    pub discovery: rayon_core::ThreadPool,
    shared: Arc<(Mutex<PoolQueue>, Condvar)>,
    workers: Vec<JoinHandle<()>>,
}

impl Default for PrepPool {
    fn default() -> Self {
        let shared = Arc::new((Mutex::new(PoolQueue::default()), Condvar::new()));
        let mut workers = Vec::with_capacity(PREP_WORKERS);
        for index in 0..PREP_WORKERS {
            let shared_worker = shared.clone();
            let handle = std::thread::Builder::new()
                .name(format!("nvn-prep-{index}"))
                .spawn(move || worker_loop(shared_worker))
                .expect("spawn nvn-prep worker");
            workers.push(handle);
        }
        let discovery = rayon_core::ThreadPoolBuilder::new()
            .num_threads(1)
            .thread_name(|_| "nvn-discovery".into())
            .build()
            .expect("spawn nvn-discovery worker");
        Self {
            discovery,
            shared,
            workers,
        }
    }
}

impl Drop for PrepPool {
    fn drop(&mut self) {
        {
            let (lock, cv) = &*self.shared;
            lock.lock().unwrap().shutdown = true;
            cv.notify_all();
        }
        for handle in self.workers.drain(..) {
            let _ = handle.join();
        }
    }
}

fn worker_loop(shared: Arc<(Mutex<PoolQueue>, Condvar)>) {
    let mut cache = WorkerCache::default();
    let (lock, cv) = &*shared;
    loop {
        let job = {
            let mut guard = lock.lock().unwrap();
            while guard.jobs.is_empty() && !guard.shutdown {
                guard = cv.wait(guard).unwrap();
            }
            if guard.shutdown && guard.jobs.is_empty() {
                return;
            }
            guard.jobs.pop_front()
        };
        let Some(job) = job else {
            continue;
        };
        let prepared = prepare_sub_chunk(
            &job.ctx,
            job.tasks,
            &mut cache.templates,
            &mut cache.cached_layout,
            &mut cache.rates,
        );
        let (slot_lock, slot_cv) = &*job.slot;
        *slot_lock.lock().unwrap() = Some(prepared);
        slot_cv.notify_all();
    }
}

pub(super) struct PreparedChunk {
    slabs: Vec<(usize, SubChunkOutput)>,
    loaded: usize,
    last_slab: usize,
    rest: VecDeque<SlotResult>,
}

impl PreparedChunk {
    fn ensure_loaded(&mut self, idx: usize) {
        while idx >= self.loaded {
            let slot = self
                .rest
                .pop_front()
                .expect("PreparedChunk exhausted before launch");
            let (lock, cv) = &*slot;
            let mut guard = lock.lock().unwrap();
            if guard.is_none() {
                let _wait = platform::frame_trace::Span::begin(
                    "nvn_draw_prepare_wait",
                    format_args!("draw={idx}"),
                );
                guard = cv.wait_while(guard, |output| output.is_none()).unwrap();
            }
            let output = guard.take().unwrap();
            let count = output.len();
            if count != 0 {
                self.slabs.push((self.loaded, output));
                self.loaded += count;
            }
        }
    }

    #[inline]
    fn locate(&mut self, idx: usize) -> (usize, usize) {
        let s = if let Some((start, vec)) = self.slabs.get(self.last_slab)
            && idx >= *start
            && idx < *start + vec.len()
        {
            self.last_slab
        } else {
            let found = self
                .slabs
                .partition_point(|(start, _)| *start <= idx)
                .saturating_sub(1);
            self.last_slab = found;
            found
        };
        (s, idx - self.slabs[s].0)
    }

    pub(super) fn peek_draw(&mut self, idx: usize) -> Option<&PreparedDraw> {
        self.ensure_loaded(idx);
        let (s, local) = self.locate(idx);
        match self.slabs[s].1[local].as_ref().ok()? {
            Prepared::Draw(draw) => Some(draw),
            Prepared::Dispatch(_) => None,
        }
    }

    pub(super) fn draw(&mut self, idx: usize) -> Result<&PreparedDraw, BootFault> {
        let Prepared::Draw(draw) = self.result(idx)? else {
            unreachable!()
        };
        Ok(draw)
    }

    pub(super) fn dispatch(&mut self, idx: usize) -> Result<&PreparedDispatch, BootFault> {
        let Prepared::Dispatch(dispatch) = self.result(idx)? else {
            unreachable!()
        };
        Ok(dispatch)
    }

    fn result(&mut self, idx: usize) -> Result<&Prepared, BootFault> {
        self.ensure_loaded(idx);
        let (s, local) = self.locate(idx);
        match &mut self.slabs[s].1[local] {
            Ok(prepared) => Ok(prepared),
            Err(err) => Err(std::mem::replace(
                err,
                fault("preparation fault already consumed"),
            )),
        }
    }

    pub(super) fn take_composite(
        &mut self,
        idx: usize,
    ) -> Option<Box<crate::graphics::native_scene::Marker>> {
        self.ensure_loaded(idx);
        let (s, local) = self.locate(idx);
        self.slabs[s].1[local].as_mut().ok().and_then(|p| match p {
            Prepared::Draw(draw) => draw.composite.take(),
            Prepared::Dispatch(_) => unreachable!(),
        })
    }
}

pub(super) struct ChunkSubmitter<'a> {
    pool: &'a PrepPool,
    ctx: Arc<PrepBatchCtx>,
    buf: Vec<Task>,
    slots: VecDeque<SlotResult>,
    job_size: usize,
}

impl<'a> ChunkSubmitter<'a> {
    fn submit_buf(&mut self, next_cap: usize) {
        let batch = std::mem::replace(&mut self.buf, Vec::with_capacity(next_cap));
        let slot: SlotResult = Arc::new((Mutex::new(None), Condvar::new()));
        self.slots.push_back(slot.clone());
        let (lock, cv) = &*self.pool.shared;
        {
            let mut guard = lock.lock().unwrap();
            guard.jobs.push_back(SubChunkJob {
                ctx: self.ctx.clone(),
                tasks: batch,
                slot,
            });
        }
        cv.notify_one();
        self.job_size = next_cap;
    }

    pub(super) fn push(&mut self, task: Task) {
        self.buf.push(task);
        if self.buf.len() == self.job_size {
            self.submit_buf((self.job_size + 2).min(12));
        }
    }

    pub(super) fn finish(
        mut self,
        inline_templates: &mut FastHashMap<(usize, usize), Arc<StageTemplate>>,
        inline_layout: &mut Option<Arc<VertexLayout>>,
        inline_rates: &mut Rates,
    ) -> PreparedChunk {
        if self.slots.is_empty() && self.buf.len() <= 2 {
            let prepared = prepare_sub_chunk(
                &self.ctx,
                self.buf,
                inline_templates,
                inline_layout,
                inline_rates,
            );
            let len = prepared.len();
            return PreparedChunk {
                slabs: if len == 0 {
                    Vec::new()
                } else {
                    vec![(0, prepared)]
                },
                loaded: len,
                last_slab: 0,
                rest: VecDeque::new(),
            };
        }
        if !self.buf.is_empty() {
            self.submit_buf(0);
        }
        PreparedChunk {
            slabs: Vec::with_capacity(self.slots.len()),
            loaded: 0,
            last_slab: 0,
            rest: self.slots,
        }
    }
}

impl PrepPool {
    pub(super) fn begin_chunk(&self, ctx: Arc<PrepBatchCtx>, first: bool) -> ChunkSubmitter<'_> {
        // Start the first jobs early. Later prefixes already have a full
        // recorder backlog and need not pay for another series of tiny jobs.
        let job_size = if first { 3 } else { 12 };
        ChunkSubmitter {
            pool: self,
            ctx,
            buf: Vec::with_capacity(job_size),
            slots: VecDeque::new(),
            job_size,
        }
    }
}

fn prepare_sub_chunk(
    ctx: &PrepBatchCtx,
    tasks: Vec<Task>,
    templates: &mut FastHashMap<(usize, usize), Arc<StageTemplate>>,
    cached_layout: &mut Option<Arc<VertexLayout>>,
    rates: &mut Rates,
) -> SubChunkOutput {
    tasks
        .into_iter()
        .map(|task| match task {
            Task::Draw(draw) => {
                prepare_one(ctx, draw, templates, cached_layout, rates).map(Prepared::Draw)
            }
            Task::Dispatch {
                template,
                bindings,
                texture_pool,
                words,
                args,
            } => {
                let launch = match args {
                    DispatchArgs::Direct(groups) => guest_shaders::Launch::Compute(groups),
                    DispatchArgs::Indirect(_) => guest_shaders::Launch::ComputeIndirect,
                };
                let mut packet = nvn::ShaderPacket::default();
                let stage = ctx.shaders.capture_stage(
                    &template,
                    &ctx.prep,
                    &ctx.read_owners,
                    &bindings,
                    launch,
                    texture_pool.as_ref(),
                    words,
                    true,
                    &mut packet,
                )?;
                let pipeline = ctx.shaders.compute_pipeline(&ctx.prep, &stage)?;
                let args = match args {
                    DispatchArgs::Direct(groups) => Dispatch::Direct(groups),
                    DispatchArgs::Indirect(addr) => {
                        Dispatch::Indirect(ctx.prep.binding(addr, 12).map_err(fault)?)
                    }
                };
                Ok(Prepared::Dispatch(PreparedDispatch {
                    stage,
                    pipeline,
                    packet,
                    args,
                }))
            }
        })
        .collect()
}

fn prepare_one(
    ctx: &PrepBatchCtx,
    task: DrawPrepTask,
    templates: &mut FastHashMap<(usize, usize), Arc<StageTemplate>>,
    cached_layout: &mut Option<Arc<VertexLayout>>,
    rates: &mut Rates,
) -> Result<PreparedDraw, BootFault> {
    let geometry = ctx.render.geometry(
        task.draw,
        task.graphics.as_ref(),
        &ctx.prep,
        cached_layout.as_ref(),
    )?;
    if cached_layout
        .as_ref()
        .is_none_or(|prev| !Arc::ptr_eq(prev, &geometry.inputs))
    {
        *cached_layout = Some(geometry.inputs.clone());
    }
    let frag_interface = ctx
        .render
        .fragment_interface(&geometry.attachments, task.alpha_test)
        .clone();
    let mut stages: StageSet<Arc<StagePacket>> = Default::default();
    let mut packet = nvn::ShaderPacket::default();
    let DrawPrepTask {
        draw,
        graphics,
        sources,
        bindings,
        texture_pool,
        base_words,
        alpha_test: _,
        initial,
        mesh,
        retain_storage,
    } = task;
    let [vert_src, frag_src, task_src, mesh_src] = sources;
    let paired_mesh = mesh_src.map(|m| ctx.shaders.pair_mesh(&m, task_src.as_ref()));
    let stage_inputs = [
        (0usize, 0usize, vert_src, bindings[0].as_ref()),
        (1usize, 1usize, frag_src, bindings[1].as_ref()),
        (2usize, 6usize, task_src, bindings[2].as_ref()),
        (3usize, 7usize, paired_mesh, bindings[3].as_ref()),
    ];
    for (output, slot, source_opt, binding_opt) in stage_inputs {
        let Some(source) = source_opt else {
            if (slot == 0 && !mesh) || (slot == 7 && mesh) {
                return Err(fault(("NVN draw missing required shader slot", slot)));
            }
            continue;
        };
        let binding = binding_opt.expect("active draw stage missing captured bindings");
        let iface = if output == 1 {
            &frag_interface
        } else {
            &geometry.inputs.interface
        };
        let key = (Arc::as_ptr(&source) as usize, Arc::as_ptr(iface) as usize);
        let tmpl = if let Some(hit) = templates.get(&key) {
            hit.clone()
        } else {
            let t = ctx.shaders.stage_template(source, Some(iface.clone()))?;
            if templates.len() > 2048 {
                templates.clear();
            }
            templates.insert(key, t.clone());
            t
        };
        let (launch, first_mesh_group) = draw_launch(draw, slot, initial);
        let words = RootWords {
            first_mesh_group,
            ..base_words
        };
        let stage = ctx.shaders.capture_stage(
            &tmpl,
            &ctx.prep,
            &ctx.read_owners,
            binding,
            launch,
            texture_pool.as_ref(),
            words,
            retain_storage,
            &mut packet,
        )?;
        stages[output] = Some(stage);
    }
    let origin_operands =
        if ctx.scene_enabled && stages[1].as_ref().is_some_and(|s| s.scene_origin_reader()) {
            let frag_bindings = bindings[1]
                .as_ref()
                .expect("origin reader missing fragment bindings");
            Some(OriginOperands {
                texture: frag_bindings.textures[10],
                camera: frag_bindings.ubo[0],
                directory: texture_pool.as_ref(),
            })
        } else {
            None
        };
    let mut prepared = ctx.render.prepare_draw(
        geometry,
        stages,
        packet,
        graphics.as_ref(),
        origin_operands,
        ctx.modes,
        &ctx.read_owners,
        &ctx.prep,
        ctx.scene_enabled,
        rates,
    )?;
    prepared.buffer_reads = bindings.map(|stage| stage.map(guest_shaders::BufferReads::from));
    Ok(prepared)
}
