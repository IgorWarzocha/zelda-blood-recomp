//! An ordered comparison and a result lease owned by its original draw condition.
use crate::{
    Error, PhysicalSlice,
    allocation::Span,
    context::Context,
    hazards::{Scope, Use, access::barrier},
};
use ash::vk::{self, AccessFlags2 as A, PipelineStageFlags2 as P};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
pub(crate) mod diagnostic;
pub(crate) mod transfer {
    //! Exact buffer actions implemented by a conditional compute dispatch.
    //! Vulkan copy/fill commands themselves ignore conditional rendering.
    use super::{Gate, Span};
    use ash::vk;

    const COPY: u32 = 16;
    const FILL: u32 = 32;
    const LANES: u32 = 32;

    pub(crate) fn supported_copy(src: &Span, dst: &Span) -> bool {
        word_span(src) && word_span(dst) && src.len == dst.len && !src.overlaps(dst)
    }

    pub(crate) fn supported_fill(dst: &Span) -> bool {
        word_span(dst)
    }

    fn word_span(span: &Span) -> bool {
        span.len != 0 && span.len % 4 == 0 && (span.buffer.address + span.offset) % 4 == 0
    }

    impl Gate {
        pub(crate) fn dispatch_copy(&self, cmd: vk::CommandBuffer, src: &Span, dst: &Span) {
            debug_assert!(supported_copy(src, dst));
            self.dispatch_transfer(cmd, src.buffer.address + src.offset, dst, COPY);
        }

        pub(crate) fn dispatch_fill(&self, cmd: vk::CommandBuffer, dst: &Span, word: u32) {
            debug_assert!(supported_fill(dst));
            self.dispatch_transfer(cmd, u64::from(word), dst, FILL);
        }

        fn dispatch_transfer(&self, cmd: vk::CommandBuffer, source: u64, dst: &Span, mode: u32) {
            let groups =
                self.engine.ctx.caps.limits.max_compute_work_group_count[0].min(u32::MAX / LANES);
            let max_words = u64::from(groups) * u64::from(LANES);
            let mut offset = 0;
            while offset < dst.len {
                let words = ((dst.len - offset) / 4).min(max_words);
                let source = if mode == COPY {
                    source + offset
                } else {
                    source
                };
                self.engine.bind(
                    cmd,
                    [source, words, dst.buffer.address + dst.offset + offset],
                    mode,
                );
                self.execute(cmd, || unsafe {
                    self.engine
                        .ctx
                        .vk
                        .cmd_dispatch(cmd, (words as u32).div_ceil(LANES), 1, 1);
                });
                offset += words * 4;
            }
        }
    }
}
mod values {
    //! Bounded page retention for distinct original conditional result words.
    use crate::{
        Error,
        allocation::{Buffer, Span},
        context::Context,
    };
    use std::{collections::VecDeque, sync::Arc};

    const PAGE_BYTES: u64 = 64 << 10;
    const RETAINED_PAGES: usize = 16;

    struct Page {
        buffer: Arc<Buffer>,
        used: u64,
    }

    #[derive(Default)]
    pub(super) struct Arena {
        current: Option<Page>,
        retired: VecDeque<Arc<Buffer>>,
        requests: u64,
        created: u64,
        reused: u64,
    }

    impl Arena {
        pub(super) fn lease(&mut self, ctx: &Arc<Context>) -> Result<Span, Error> {
            if let Some(page) = &mut self.current
                && Arc::strong_count(&page.buffer) == 1
            {
                // Every comparison, gate, recording and in-flight submission owns
                // this same Buffer strongly. No weak value lease can revive a word.
                page.used = 0;
                self.reused += 1;
            }
            let replace = self.current.as_ref().is_none_or(|p| p.used == PAGE_BYTES);
            if replace {
                let available = self.retired.iter().position(|b| Arc::strong_count(b) == 1);
                let buffer = if let Some(index) = available {
                    self.reused += 1;
                    self.retired.remove(index).unwrap()
                } else {
                    let buffer = Buffer::predicate(ctx, PAGE_BYTES)?;
                    self.created += 1;
                    buffer
                };
                if let Some(previous) = self.current.replace(Page { buffer, used: 0 }) {
                    while self.retired.len() >= RETAINED_PAGES {
                        self.retired.pop_front();
                    }
                    self.retired.push_back(previous.buffer);
                }
            }
            let page = self.current.as_mut().unwrap();
            let span = Span {
                buffer: page.buffer.clone(),
                offset: page.used,
                len: 4,
            };
            page.used += 4;
            self.requests += 1;
            if replace || self.requests.is_multiple_of(1024) {
                platform::frame_trace::event(
                    "nvn_predicate_values",
                    format_args!(
                        "values={} pages_created={} page_reuses={} words_per_page={} cached_pages={} cached_page_bytes={}",
                        self.requests,
                        self.created,
                        self.reused,
                        PAGE_BYTES / 4,
                        self.retired.len() + 1,
                        (self.retired.len() as u64 + 1) * PAGE_BYTES,
                    ),
                );
            }
            Ok(span)
        }
    }
}
#[derive(Debug, Default)]
pub struct PredicateLineage {
    pub tail: Option<u64>,
    pub cpu: [u64; 2],
    pub pools: [u64; 2],
    pub pending: [Option<(usize, u64)>; 2],
}

#[derive(Clone)]
pub enum PredicateOperand {
    Immediate(u64),
    Device(PhysicalSlice),
}

/// Only ordered Device admission leases new result words. Recorders and
/// retired programs keep individual result buffers and the executable only.
#[derive(Default)]
pub struct Admission {
    values: values::Arena,
    engine: Option<Arc<Engine>>,
}

pub(crate) struct Engine {
    ctx: Arc<Context>,
    batches: crate::upload_arena::Uploads,
    pipeline: vk::Pipeline,
    layout: vk::PipelineLayout,
    api: ash::ext::conditional_rendering::Device,
    tracing: bool,
    trace_count: AtomicUsize,
}

pub struct Gate {
    engine: Arc<Engine>,
    read: Use,
}

impl Gate {
    pub(crate) fn engine(&self) -> &Arc<Engine> {
        &self.engine
    }

    pub(crate) fn read(&self) -> &Use {
        &self.read
    }

    pub fn execute(&self, cmd: vk::CommandBuffer, action: impl FnOnce()) {
        let result = &self.read.span;
        unsafe {
            (self.engine.api.fp().cmd_begin_conditional_rendering_ext)(
                cmd,
                &vk::ConditionalRenderingBeginInfoEXT::default()
                    .buffer(result.buffer.handle)
                    .offset(result.offset),
            );
        }
        action();
        unsafe { (self.engine.api.fp().cmd_end_conditional_rendering_ext)(cmd) };
    }
}

pub(crate) struct Comparison {
    pub(crate) gate: Arc<Gate>,
    // Original admitted native operands: mask, first, second, result address.
    // Original slices retain mapping incarnations and private upload owners.
    words: [u64; 4],
    reads: [Option<PhysicalSlice>; 2],
    pub(crate) diagnostic: Option<Arc<diagnostic::Snapshot>>,
}

impl Admission {
    pub(crate) fn compare(
        &mut self,
        ctx: &Arc<Context>,
        tracing: bool,
        diagnostic_sources: Vec<[u8; 32]>,
        body: u64,
        operands: [PredicateOperand; 2],
        not_equal: bool,
        guest_address: u64,
        lineage: Option<PredicateLineage>,
    ) -> Result<Comparison, Error> {
        let engine = match &self.engine {
            Some(engine) => engine.clone(),
            None => {
                let engine = Arc::new(Engine::new(ctx, tracing)?);
                self.engine = Some(engine.clone());
                engine
            }
        };
        let result = self.values.lease(&engine.ctx)?;
        let gate = Arc::new(Gate {
            engine: engine.clone(),
            read: Use {
                span: result,
                scope: Scope::new(
                    P::CONDITIONAL_RENDERING_EXT,
                    A::CONDITIONAL_RENDERING_READ_EXT,
                    false,
                ),
            },
        });
        let diagnostic = if engine.tracing && !diagnostic_sources.is_empty() {
            let ordinal = engine.trace_count.fetch_add(1, Ordering::Relaxed);
            if ordinal < diagnostic::MAX_SNAPSHOTS {
                Some(Arc::new(diagnostic::Snapshot::new(
                    ctx,
                    diagnostic_sources,
                    body,
                    guest_address,
                    not_equal,
                    &operands,
                    lineage.unwrap_or_default(),
                )?))
            } else {
                if ordinal == diagnostic::MAX_SNAPSHOTS {
                    eprintln!(
                        "nvn.predicate_snapshot capacity exhausted after {} selected bodies",
                        diagnostic::MAX_SNAPSHOTS
                    );
                }
                None
            }
        } else {
            None
        };
        let address = gate.read.span.buffer.address + gate.read.span.offset;
        let mut words = [u64::from(not_equal) << 2, 0, 0, address];
        let mut reads = [None, None];
        for (index, operand) in operands.into_iter().enumerate() {
            words[index + 1] = match operand {
                PredicateOperand::Immediate(value) => value,
                PredicateOperand::Device(slice) => {
                    if slice.size() != 8 || slice.address() % 8 != 0 {
                        return Err(Error::Invalid("unaligned render predicate operand"));
                    }
                    if !Arc::ptr_eq(ctx, &slice.span.buffer.ctx) {
                        return Err(Error::WrongDevice);
                    }
                    if !slice.mappings_current() {
                        return Err(Error::StaleMapping);
                    }
                    words[0] |= 1 << index;
                    let address = slice.address();
                    reads[index] = Some(slice);
                    address
                }
            };
        }
        Ok(Comparison {
            gate,
            words,
            reads,
            diagnostic,
        })
    }
}

impl Engine {
    pub(crate) fn new_copy_engine(ctx: &Arc<Context>) -> Result<Arc<Self>, Error> {
        Ok(Arc::new(Self::new(ctx, false)?))
    }

    pub(crate) fn record_copy_table(&self, cmd: vk::CommandBuffer, entry_bda: u64, words: u32) {
        self.dispatch(
            cmd,
            [entry_bda, u64::from(words), 0],
            64,
            words.div_ceil(32),
        );
    }

    fn new(ctx: &Arc<Context>, tracing: bool) -> Result<Self, Error> {
        let range = [vk::PushConstantRange::default()
            .stage_flags(vk::ShaderStageFlags::COMPUTE)
            .size(28)];
        let layout = unsafe {
            ctx.vk.create_pipeline_layout(
                &vk::PipelineLayoutCreateInfo::default().push_constant_ranges(&range),
                None,
            )
        }?;
        let mut engine = Self {
            ctx: ctx.clone(),
            batches: crate::upload_arena::Uploads::shader_data(),
            layout,
            pipeline: vk::Pipeline::null(),
            api: ash::ext::conditional_rendering::Device::new(&ctx.instance, &ctx.vk),
            tracing,
            trace_count: AtomicUsize::new(0),
        };
        let spirv = include_bytes!("predicate/compare.comp.spv")
            .chunks_exact(4)
            .map(|word| u32::from_le_bytes(word.try_into().unwrap()))
            .collect::<Vec<_>>();
        let shader = native_vk::graphics::DeviceShaderStage {
            stage: vk::ShaderStageFlags::COMPUTE,
            spirv: &spirv,
            specialization: &[],
            subgroup32: false,
            full_subgroups: false,
        };
        engine.pipeline = unsafe {
            ctx.renderer
                .create_compute_pipeline(layout, &shader, "nvn.predicate")
        }?;
        Ok(engine)
    }

    pub(crate) fn batch_data(
        &self,
        rows: impl ExactSizeIterator<Item = [u64; 8]>,
    ) -> Result<Span, Error> {
        self.batches.fill(
            &self.ctx,
            rows.len() * 64,
            |error| error,
            |out| {
                let mut words = rows.flatten();
                for slot in out.chunks_exact_mut(8) {
                    let word = words
                        .next()
                        .ok_or(Error::Invalid("short predicate batch"))?;
                    slot.write_copy_of_slice(&word.to_ne_bytes());
                }
                if words.next().is_some() {
                    return Err(Error::Invalid("oversize predicate batch"));
                }
                Ok(unsafe { out.assume_init_ref() })
            },
        )
    }

    pub(crate) fn record_batch(&self, cmd: vk::CommandBuffer, table: u64, count: u32) {
        self.dispatch(cmd, [table, u64::from(count), 0], 8, count.div_ceil(32));
    }

    fn dispatch(&self, cmd: vk::CommandBuffer, words: [u64; 3], mask: u32, groups: u32) {
        self.bind(cmd, words, mask);
        unsafe { self.ctx.vk.cmd_dispatch(cmd, groups, 1, 1) };
    }

    fn bind(&self, cmd: vk::CommandBuffer, words: [u64; 3], mask: u32) {
        let mut bytes = [0; 28];
        for (slot, word) in bytes[..24].chunks_exact_mut(8).zip(words) {
            slot.copy_from_slice(&word.to_ne_bytes());
        }
        bytes[24..].copy_from_slice(&mask.to_ne_bytes());
        unsafe {
            self.ctx
                .vk
                .cmd_bind_pipeline(cmd, vk::PipelineBindPoint::COMPUTE, self.pipeline);
            self.ctx.vk.cmd_push_constants(
                cmd,
                self.layout,
                vk::ShaderStageFlags::COMPUTE,
                0,
                &bytes,
            );
        }
    }
}

impl Comparison {
    pub(crate) fn gate_identity(&self) -> usize {
        self.gate() as *const Gate as usize
    }

    pub(crate) fn engine(&self) -> &Arc<Engine> {
        &self.gate().engine
    }

    pub(crate) fn batchable(&self) -> bool {
        self.diagnostic.is_none()
    }

    pub(crate) fn operands(&self) -> &[u64; 4] {
        &self.words
    }

    pub(crate) fn table_words(&self, mirror: u64) -> [u64; 8] {
        let [mask, first, second, dst] = self.words;
        [4, mask, first, second, dst, mirror, 0, 0]
    }

    pub(crate) fn reads(&self) -> impl Iterator<Item = &Span> {
        self.reads.iter().flatten().map(|slice| &slice.span)
    }

    pub(crate) fn result(&self) -> &Span {
        &self.gate().read.span
    }

    pub(crate) fn gate(&self) -> &Gate {
        &self.gate
    }
    pub(crate) fn result_scope(&self) -> Scope {
        let mut scope = Scope::new(P::COMPUTE_SHADER, A::SHADER_STORAGE_WRITE, true);
        if self.diagnostic.is_some() {
            scope.stages |= P::COPY;
            scope.access |= A::TRANSFER_READ;
        }
        scope
    }
    pub(crate) fn read_scope(&self) -> Scope {
        let mut scope = Scope::new(P::COMPUTE_SHADER, A::SHADER_STORAGE_READ, false);
        if self.diagnostic.is_some() {
            scope.stages |= P::COPY;
            scope.access |= A::TRANSFER_READ;
        }
        scope
    }
    pub fn record(&self, cmd: vk::CommandBuffer) {
        let engine = self.engine();
        let vk = &engine.ctx.vk;
        let result = self.result();
        let [mask, first, second, dst] = self.words;
        if let Some(snapshot) = &self.diagnostic {
            snapshot.inputs(cmd, self);
        }
        // Normal range hazards own result production, conditional consumption
        // and genuine replay. Distinct words introduce no scratch reuse edge.
        engine.dispatch(cmd, [first, second, dst], mask as u32, 1);
        if let Some(snapshot) = &self.diagnostic {
            let dependency = [barrier(
                result.buffer.handle,
                result.offset,
                result.offset + 4,
                Scope::new(P::COMPUTE_SHADER, A::SHADER_STORAGE_WRITE, true),
                Scope::new(P::COPY, A::TRANSFER_READ, false),
            )];
            unsafe {
                vk.cmd_pipeline_barrier2(
                    cmd,
                    &vk::DependencyInfo::default().buffer_memory_barriers(&dependency),
                );
            }
            snapshot.result(cmd, result);
        }
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        unsafe {
            self.ctx.vk.destroy_pipeline(self.pipeline, None);
            self.ctx.vk.destroy_pipeline_layout(self.layout, None);
        }
    }
}
