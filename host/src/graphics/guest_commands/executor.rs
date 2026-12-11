//! Single-walk execution of frozen `RecordedList` command streams directly onto
//! `nvn::Device` (`DirectRecorder`).
use super::{
    BootFault, GuestDevice,
    capture::{Cmd, DeferredKind, RecordedList},
    events, fault,
    graphics::{Condition, Graphics, GraphicsRead, RenderMode, Stream, make_targets},
    prep_pool::{DrawPrepTask, PrepBatchCtx},
    queue::Queue,
    render::{self},
    state_objects::COLOR,
    sync::Issue,
};
use crate::{
    graphics::{
        guest_memory::{DescriptorPool, Resources},
        guest_shaders::{self, Launch, RootWords, StageTemplate},
        native_backend::DeviceModes,
        native_scene::{Marker, PreparedMarker},
    },
    map::SharedSpace,
};
use nvn::{Gate, PredicateOperand, SamplePolicy, ShaderPacket};
use platform::fast_hash::FastHashMap;
use shader::native as n;
use smallvec::SmallVec;
use std::sync::Arc;

#[derive(Clone, Copy)]
struct RawWritePoolCache {
    guest_lo: u64,
    guest_hi: u64,
    pool_serial: u64,
    has_images: bool,
    aliases_gen: u64,
    mapping_cut: (u64, u64),
}

pub(super) struct ExecState {
    pub graphics: Arc<Graphics>,
    pub sources: [Option<Arc<n::Source>>; n::STAGE_COUNT],
    pub bindings: [guest_shaders::Bindings; n::STAGE_COUNT],
    pub texture_pool: Option<DescriptorPool>,
    pub sampler_pool: Option<DescriptorPool>,
    pub strides: super::texture_copy::Strides,
    pub engine: u8,
    pub predicate: Option<Condition>,
    pub render_disabled: bool,
    pub gate: Option<Arc<Gate>>,
    pub next_sample_is_reset: Option<bool>,
    gate_cache: FastHashMap<(u64, bool), Arc<Gate>>,
    gate_addr_min: u64,
    gate_addr_max: u64,
    pub rates: render::Rates,
    templates: FastHashMap<(usize, usize), Arc<StageTemplate>>,
    cached_vertex_layout: Option<Arc<super::render::VertexLayout>>,
    cached_pool_words: Option<(u32, u32, RootWords)>,
    span_cache: SmallVec<[nvn::BindingSpan; 4]>,
    raw_write_pool_cache: SmallVec<[RawWritePoolCache; 2]>,
    last_targets: SmallVec<[u64; 10]>,
    last_rate_id: u64,
}

impl Default for ExecState {
    fn default() -> Self {
        Self {
            graphics: Arc::new(Graphics::default()),
            sources: Default::default(),
            bindings: std::array::from_fn(|_| guest_shaders::Bindings::default()),
            texture_pool: None,
            sampler_pool: None,
            strides: Default::default(),
            engine: 0,
            predicate: None,
            render_disabled: false,
            gate: None,
            next_sample_is_reset: None,
            gate_cache: FastHashMap::default(),
            gate_addr_min: u64::MAX,
            gate_addr_max: 0,
            rates: Default::default(),
            templates: FastHashMap::default(),
            cached_vertex_layout: None,
            cached_pool_words: None,
            span_cache: SmallVec::new(),
            raw_write_pool_cache: SmallVec::new(),
            last_targets: SmallVec::new(),
            last_rate_id: 0,
        }
    }
}

fn scan_next_sample_is_reset(
    cursor: &Cursor,
    work: &std::collections::VecDeque<super::queue::Work>,
) -> bool {
    for (list, start_idx) in cursor.stack.iter().rev() {
        for cmd in &list.cmds[*start_idx..] {
            match *cmd {
                Cmd::CounterSamplesReset => return true,
                Cmd::CounterSamplesReport(_) => return false,
                Cmd::CallList(idx) => match list.lists[idx as usize].first_sample_op {
                    1 => return true,
                    2 => return false,
                    _ => {}
                },
                _ => {}
            }
        }
    }
    for item in work {
        let super::queue::Work::Submit {
            cursor: next_cur, ..
        } = item
        else {
            break;
        };
        for (list, start_idx) in next_cur.stack.iter().rev() {
            if *start_idx == 0 {
                match list.first_sample_op {
                    1 => return true,
                    2 => return false,
                    _ => continue,
                }
            }
            for cmd in &list.cmds[*start_idx..] {
                match *cmd {
                    Cmd::CounterSamplesReset => return true,
                    Cmd::CounterSamplesReport(_) => return false,
                    Cmd::CallList(idx) => match list.lists[idx as usize].first_sample_op {
                        1 => return true,
                        2 => return false,
                        _ => {}
                    },
                    _ => {}
                }
            }
        }
    }
    false
}

const DRAW_WINDOW: usize = 512;

fn maybe_publish_prefix(guest: &mut GuestDevice, rp_boundary: bool) -> Result<(), BootFault> {
    let open_draws = guest.device.open_draws();
    let boundary = rp_boundary || !guest.device.in_rp();
    // A whole captured window can occupy the recorder for longer than the
    // previous submission. Only cut a running pass early if the GPU drained.
    if open_draws >= 768
        || (boundary && open_draws >= 256)
        || ((open_draws >= DRAW_WINDOW as u32 || (boundary && open_draws >= 96))
            && guest.device.gpu_idle().map_err(fault)?)
    {
        let _ = guest.commands.flush_open_batch(&mut guest.device)?;
    }
    Ok(())
}

fn source_may_write_global(src: &n::Source) -> bool {
    !src.analysis_result_ready()
        || src
            .analysis()
            .is_ok_and(|a| a.global_access & n::ACCESS_WRITE != 0)
}

impl ExecState {
    fn stage_template(
        &mut self,
        shaders: &guest_shaders::State,
        source: &Arc<n::Source>,
        interface: Option<&Arc<guest_shaders::GraphicsInterface>>,
    ) -> Result<Arc<StageTemplate>, BootFault> {
        let key = (
            Arc::as_ptr(source) as usize,
            interface.map_or(0, |iface| Arc::as_ptr(iface) as usize),
        );
        if let Some(hit) = self.templates.get(&key) {
            return Ok(hit.clone());
        }
        let tmpl = shaders.stage_template(source.clone(), interface.cloned())?;
        if self.templates.len() > 2048 {
            self.templates.clear();
        }
        self.templates.insert(key, tmpl.clone());
        Ok(tmpl)
    }

    fn pool_words(&mut self, device: &nvn::Preparation) -> Result<RootWords, BootFault> {
        let tex_id = self
            .texture_pool
            .as_ref()
            .map_or(u32::MAX, DescriptorPool::direct_base);
        let samp_id = self
            .sampler_pool
            .as_ref()
            .map_or(u32::MAX, DescriptorPool::direct_base);
        if let Some((t, s, words)) = self.cached_pool_words
            && t == tex_id
            && s == samp_id
        {
            return Ok(words);
        }
        let words = RootWords::default().with_pools(
            self.texture_pool.as_ref(),
            self.sampler_pool.as_ref(),
            device,
        )?;
        self.cached_pool_words = Some((tex_id, samp_id, words));
        Ok(words)
    }

    fn resolve_binding(
        &mut self,
        prep: &nvn::Preparation,
        addr: u64,
        size: u64,
    ) -> Result<nvn::PhysicalSlice, BootFault> {
        for i in 0..self.span_cache.len() {
            if let Some(slice) = self.span_cache[i].bind(prep, addr, size) {
                if i != 0 {
                    self.span_cache[..=i].rotate_right(1);
                }
                return Ok(slice);
            }
        }
        let slice = prep.binding(addr, size).map_err(fault)?;
        if let Some(span) = slice.binding_span() {
            if self.span_cache.len() == 4 {
                self.span_cache.pop();
            }
            self.span_cache.insert(0, span);
        }
        Ok(slice)
    }

    fn record_sample_report_fast(
        &mut self,
        prep: &nvn::Preparation,
        rec: &mut nvn::direct::DirectRecorder<'_>,
        samples: &nvn::Samples,
        addr: u64,
    ) -> Result<(), BootFault> {
        for i in 0..self.span_cache.len() {
            if rec
                .sample_report_span(samples, &self.span_cache[i], addr)
                .map_err(fault)?
            {
                if i != 0 {
                    self.span_cache[..=i].rotate_right(1);
                }
                return Ok(());
            }
        }
        let dst = self.resolve_binding(prep, addr, 16)?;
        rec.sample_report(samples, &dst).map_err(fault)
    }

    fn record_timestamp_fast(
        &mut self,
        prep: &nvn::Preparation,
        rec: &mut nvn::direct::DirectRecorder<'_>,
        addr: u64,
        top: bool,
    ) -> Result<(), BootFault> {
        for i in 0..self.span_cache.len() {
            if rec
                .report_timestamp_span(&self.span_cache[i], addr, top)
                .map_err(fault)?
            {
                if i != 0 {
                    self.span_cache[..=i].rotate_right(1);
                }
                return Ok(());
            }
        }
        let dst = self.resolve_binding(prep, addr, 16)?;
        rec.report_timestamp(&dst, top).map_err(fault)
    }

    fn note_raw_write_cached(
        &mut self,
        prep: &nvn::Preparation,
        resources: &Resources,
        addr: u64,
        len: u64,
    ) {
        if len == 0 {
            return;
        }
        let aliases = resources.aliases();
        let gen_now = aliases.image_pools_gen();
        let cut = prep.mapping_cut();
        let end = addr.saturating_add(len);
        for i in 0..self.raw_write_pool_cache.len() {
            let e = self.raw_write_pool_cache[i];
            if addr >= e.guest_lo
                && end <= e.guest_hi
                && e.aliases_gen == gen_now
                && e.mapping_cut == cut
            {
                if i != 0 {
                    self.raw_write_pool_cache[..=i].rotate_right(1);
                }
                if e.has_images {
                    let off = addr - e.guest_lo;
                    aliases.mark_raw_write(e.pool_serial, off..off + len);
                }
                return;
            }
        }
        let Some((lo, hi, serial, range, is_virt)) = resources.pool_extent_for_address(addr, len)
        else {
            return;
        };
        let has_images = aliases.pool_has_images(serial);
        if !is_virt {
            if self.raw_write_pool_cache.len() == 2 {
                self.raw_write_pool_cache.pop();
            }
            self.raw_write_pool_cache.insert(
                0,
                RawWritePoolCache {
                    guest_lo: lo,
                    guest_hi: hi,
                    pool_serial: serial,
                    has_images,
                    aliases_gen: gen_now,
                    mapping_cut: cut,
                },
            );
        }
        if has_images {
            aliases.mark_raw_write(serial, range);
        }
    }

    fn invalidate_gates_all(&mut self) {
        self.gate_cache.clear();
        self.gate_addr_min = u64::MAX;
        self.gate_addr_max = 0;
        self.gate = None;
    }

    fn invalidate_gates_range(&mut self, start: u64, len: u64) {
        if len == 0 {
            return;
        }
        let end = start.saturating_add(len);
        if self
            .predicate
            .is_some_and(|c| c.address < end && start < c.address.saturating_add(24))
        {
            self.gate = None;
        }
        if self.gate_cache.is_empty() || end <= self.gate_addr_min || start >= self.gate_addr_max {
            return;
        }
        if len == 16 && start % 8 == 0 {
            for addr in [
                start.wrapping_sub(16),
                start.wrapping_sub(8),
                start,
                start.wrapping_add(8),
            ] {
                self.gate_cache.remove(&(addr, false));
                self.gate_cache.remove(&(addr, true));
            }
        } else {
            self.gate_cache
                .retain(|&(addr, _), _| !(addr < end && start < addr.saturating_add(24)));
        }
    }

    fn ensure_gate(
        &mut self,
        cursor: &Cursor,
        work: &std::collections::VecDeque<super::queue::Work>,
        device: &mut nvn::Device,
    ) -> Result<Option<Arc<Gate>>, BootFault> {
        let Some(cond) = self.predicate else {
            return Ok(None);
        };
        if let Some(gate) = &self.gate {
            return Ok(Some(gate.clone()));
        }
        if let Some(gate) = self.gate_cache.get(&(cond.address, cond.not_equal)) {
            self.gate = Some(gate.clone());
            return Ok(Some(gate.clone()));
        }

        let mut to_compare: SmallVec<[Condition; 64]> = SmallVec::new();
        to_compare.push(cond);
        let mut seen_compare: Option<platform::fast_hash::FastHashSet<(u64, bool)>> = None;
        let has_global_writer = [0usize, 1, 6, 7]
            .into_iter()
            .filter_map(|s| self.sources[s].as_ref())
            .any(|src| source_may_write_global(src));
        if !has_global_writer {
            let mut scan_stack: SmallVec<[(&RecordedList, usize); 8]> =
                cursor.stack.iter().map(|(l, i)| (&**l, *i)).collect();
            let mut work_iter = work.iter();
            let mut written: SmallVec<[(u64, u64); 64]> = SmallVec::new();
            let mut written_min = u64::MAX;
            let mut written_max = 0u64;
            let mut scanned = 0usize;
            loop {
                let Some(&(list, idx)) = scan_stack.last() else {
                    if let Some(super::queue::Work::Submit {
                        cursor: next_cur, ..
                    }) = work_iter.next()
                    {
                        scan_stack.extend(next_cur.stack.iter().map(|(l, i)| (&**l, *i)));
                        continue;
                    }
                    break;
                };
                if idx >= list.cmds.len() {
                    scan_stack.pop();
                    continue;
                }
                let cmd = list.cmds[idx];
                scan_stack.last_mut().unwrap().1 = idx + 1;
                scanned += 1;
                if scanned > 8192 {
                    break;
                }
                match cmd {
                    Cmd::SetRenderMode(RenderMode::Conditional(c)) => {
                        let c_end = c.address.saturating_add(24);
                        if c.address < written_max
                            && written_min < c_end
                            && written.iter().any(|&(s, e)| c.address < e && s < c_end)
                        {
                            break;
                        }
                        if !self.gate_cache.contains_key(&(c.address, c.not_equal)) {
                            let is_new = if let Some(seen) = seen_compare.as_mut() {
                                seen.insert((c.address, c.not_equal))
                            } else if !to_compare.contains(&c) {
                                if to_compare.len() >= 16 {
                                    let mut set = platform::fast_hash::FastHashSet::default();
                                    set.reserve(64);
                                    for item in &to_compare {
                                        set.insert((item.address, item.not_equal));
                                    }
                                    set.insert((c.address, c.not_equal));
                                    seen_compare = Some(set);
                                }
                                true
                            } else {
                                false
                            };
                            if is_new {
                                to_compare.push(c);
                                if to_compare.len() >= 1024 {
                                    break;
                                }
                            }
                        }
                    }
                    Cmd::CounterSamplesReport(a) | Cmd::CounterTimestamp { address: a, .. } => {
                        if written.len() >= 512 {
                            break;
                        }
                        let end = a.saturating_add(16);
                        written_min = written_min.min(a);
                        written_max = written_max.max(end);
                        written.push((a, end));
                    }
                    Cmd::UploadUniform { dst, len, .. } => {
                        if written.len() >= 512 {
                            break;
                        }
                        let end = dst.saturating_add(u64::from(len));
                        written_min = written_min.min(dst);
                        written_max = written_max.max(end);
                        written.push((dst, end));
                    }
                    Cmd::ClearBuffer { dst, size, .. } | Cmd::CopyBuffer { dst, size, .. } => {
                        if written.len() >= 512 {
                            break;
                        }
                        let end = dst.saturating_add(size);
                        written_min = written_min.min(dst);
                        written_max = written_max.max(end);
                        written.push((dst, end));
                    }
                    Cmd::CallList(i) => {
                        if scan_stack.len() < 8 {
                            scan_stack.push((&list.lists[i as usize], 0));
                        } else {
                            break;
                        }
                    }
                    Cmd::BindProgram { mask, program_idx } if program_idx != u32::MAX => {
                        if let Some(prog) = list.programs[program_idx as usize].as_ref() {
                            let mut stop = false;
                            for stage in [0usize, 1, 6, 7] {
                                if (mask & (1u8 << stage)) != 0
                                    && let Some(src) = prog.source_ref(stage)
                                    && source_may_write_global(src)
                                {
                                    stop = true;
                                    break;
                                }
                            }
                            if stop {
                                break;
                            }
                        }
                    }
                    Cmd::Dispatch(_)
                    | Cmd::DispatchIndirect(_)
                    | Cmd::EventSignal(_)
                    | Cmd::EventWait(_)
                    | Cmd::WaitSync(_) => {
                        break;
                    }
                    Cmd::Barrier(b) if b.global_scope() => {
                        break;
                    }
                    _ => {}
                }
            }
        }

        let prep = device.preparation().admit_mappings().map_err(fault)?;
        let mut items: Vec<([PredicateOperand; 2], bool, u64)> =
            Vec::with_capacity(to_compare.len());
        for (i, &c) in to_compare.iter().enumerate() {
            let (op0, op1) = if i == 0 {
                let addr1 = c
                    .address
                    .checked_add(16)
                    .ok_or_else(|| fault("NVN address overflow"))?;
                (
                    self.resolve_binding(&prep, c.address, 8)?,
                    self.resolve_binding(&prep, addr1, 8)?,
                )
            } else {
                let Some(addr1) = c.address.checked_add(16) else {
                    break;
                };
                let Ok(b0) = self.resolve_binding(&prep, c.address, 8) else {
                    break;
                };
                let Ok(b1) = self.resolve_binding(&prep, addr1, 8) else {
                    break;
                };
                (b0, b1)
            };
            items.push((
                [PredicateOperand::Device(op0), PredicateOperand::Device(op1)],
                c.not_equal,
                c.address,
            ));
        }

        let gates = device
            .record_with_predicate(|rec, adm| rec.compare_predicates_batch(adm, items))
            .map_err(fault)?;
        if self.gate_cache.len() > 2048 {
            self.gate_cache.clear();
            self.gate_addr_min = u64::MAX;
            self.gate_addr_max = 0;
        }
        let first_gate = gates[0].clone();
        for (c, gate) in to_compare.into_iter().zip(gates) {
            self.gate_addr_min = self.gate_addr_min.min(c.address);
            self.gate_addr_max = self.gate_addr_max.max(c.address.saturating_add(24));
            self.gate_cache.insert((c.address, c.not_equal), gate);
        }
        self.gate = Some(first_gate.clone());
        Ok(Some(first_gate))
    }
}

pub(super) struct Cursor {
    stack: SmallVec<[(Arc<RecordedList>, usize); 8]>,
}

impl Cursor {
    pub fn new(lists: SmallVec<[Arc<RecordedList>; 8]>) -> Self {
        let mut stack = SmallVec::with_capacity(lists.len());
        for list in lists.into_iter().rev() {
            stack.push((list, 0));
        }
        Self { stack }
    }

    fn next(&mut self) -> Option<(Arc<RecordedList>, Cmd)> {
        while let Some((list, idx)) = self.stack.last_mut() {
            if *idx < list.cmds.len() {
                let cmd = list.cmds[*idx];
                *idx += 1;
                return Some((list.clone(), cmd));
            }
            self.stack.pop();
        }
        None
    }

    fn rewind_one(&mut self) {
        if let Some((_, idx)) = self.stack.last_mut() {
            *idx = idx.saturating_sub(1);
        }
    }

    pub(super) fn peek_ref(&self) -> Option<(&Arc<RecordedList>, Cmd)> {
        for (list, idx) in self.stack.iter().rev() {
            if *idx < list.cmds.len() {
                return Some((list, list.cmds[*idx]));
            }
        }
        None
    }

    fn advance(&mut self) {
        while let Some((list, idx)) = self.stack.last_mut() {
            if *idx < list.cmds.len() {
                *idx += 1;
                if *idx == list.cmds.len() {
                    self.stack.pop();
                }
                return;
            }
            self.stack.pop();
        }
    }

    fn push_call(&mut self, list: Arc<RecordedList>) {
        self.stack.push((list, 0));
    }
}

pub(super) enum StepOutcome {
    Done,
    SignalYield,
    WaiterYield,
    WaitEvent,
    WaitSync,
    WaitSubmission(nvn::Submission),
    CameraPending {
        receipt: nvn::Submission,
        marker: Marker,
    },
}

enum ChunkOp {
    Draw {
        draw_idx: usize,
        gate: Option<Arc<Gate>>,
        sample_policy: SamplePolicy,
        indirect: bool,
    },
    UploadUniform {
        dst: u64,
        list: Arc<RecordedList>,
        bytes_off: u32,
        len: u32,
    },
    Barrier(nvn::Barrier),
    SampleReset,
    SampleReport(u64),
    Timestamp {
        address: u64,
        top: bool,
    },
    MaybePublish,
}

#[inline]
fn opt_f32_bits_eq(a: Option<f32>, b: f32) -> bool {
    a.is_some_and(|x| x.to_bits() == b.to_bits())
}

#[inline]
fn opt_f32_arr_bits_eq<const N: usize>(a: Option<[f32; N]>, b: [f32; N]) -> bool {
    a.is_some_and(|x| x.map(f32::to_bits) == b.map(f32::to_bits))
}

fn apply_state_cmd(
    list: &RecordedList,
    cmd: Cmd,
    exec: &mut ExecState,
    deferred: &FastHashMap<u64, u64>,
) -> Option<bool> {
    match cmd {
        Cmd::Engine(engine) => exec.engine = engine,
        Cmd::CopyRowStride(s) => exec.strides.row = Some(s),
        Cmd::CopyImageStride(s) => exec.strides.image = Some(s),
        Cmd::SetTexturePool(idx) => {
            exec.texture_pool = Some(list.pools[idx as usize].clone());
            exec.cached_pool_words = None;
        }
        Cmd::SetSamplerPool(idx) => {
            exec.sampler_pool = Some(list.pools[idx as usize].clone());
            exec.cached_pool_words = None;
        }
        Cmd::BindProgram { mask, program_idx } => {
            let prog = (program_idx != u32::MAX)
                .then(|| list.programs[program_idx as usize].as_ref())
                .flatten();
            for stage in 0..8usize {
                if mask & (1u8 << stage) != 0 {
                    let source = prog.and_then(|p| p.source(stage));
                    if let Some(s) = &source {
                        s.queue_analysis();
                    }
                    exec.sources[stage] = source;
                }
            }
        }
        Cmd::BindBuffers {
            stage,
            uniform,
            first,
            count,
            range_idx,
        } => {
            let b = &mut exec.bindings[stage as usize];
            let src = &list.ranges[range_idx as usize..range_idx as usize + count as usize];
            if uniform {
                b.ubo.set_slice(first as usize, src);
            } else {
                b.ssbo.set_slice(first as usize, src);
            }
        }
        Cmd::BindUniform1 { stage, slot, range } => {
            exec.bindings[stage as usize].ubo.set(slot as usize, range);
        }
        Cmd::BindStorage1 { stage, slot, range } => {
            exec.bindings[stage as usize].ssbo.set(slot as usize, range);
        }
        Cmd::BindHandles {
            stage,
            kind,
            first,
            count,
            handle_idx,
        } => {
            let b = &mut exec.bindings[stage as usize];
            let src = &list.handles[handle_idx as usize..handle_idx as usize + count as usize];
            match kind {
                DeferredKind::Texture => b.textures.set_slice(first as usize, src),
                DeferredKind::Sampler => b.samplers.set_slice(first as usize, src),
                DeferredKind::Image => b.images.set_slice(first as usize, src),
            }
        }
        Cmd::BindHandle1 {
            stage,
            kind,
            slot,
            handle,
        } => {
            let b = &mut exec.bindings[stage as usize];
            match kind {
                DeferredKind::Texture => b.textures.set(slot as usize, handle),
                DeferredKind::Sampler => b.samplers.set(slot as usize, handle),
                DeferredKind::Image => b.images.set(slot as usize, handle),
            }
        }
        Cmd::BindHandlesDeferred {
            stage,
            kind,
            first,
            count,
            addr,
        } => {
            let b = &mut exec.bindings[stage as usize];
            for i in 0..usize::from(count) {
                let key = addr + (i as u64) * 8;
                let handle = deferred.get(&key).copied().unwrap_or(0);
                let slot = first as usize + i;
                match kind {
                    DeferredKind::Texture => b.textures.set(slot, handle),
                    DeferredKind::Sampler => b.samplers.set(slot, handle),
                    DeferredKind::Image => b.images.set(slot, handle),
                }
            }
        }
        Cmd::PushConstants {
            stages_mask,
            bank,
            first_word,
            word_count,
            bytes_off,
        } => {
            let off = bytes_off as usize;
            let n = word_count as usize;
            let raw = &list.bytes[off..off + n * 4];
            let mut words = [0u32; 64];
            for (dst, chunk) in words[..n].iter_mut().zip(raw.chunks_exact(4)) {
                *dst = u32::from_le_bytes(chunk.try_into().unwrap());
            }
            let mut rem = stages_mask;
            while rem != 0 {
                let stage = rem.trailing_zeros() as usize;
                rem &= rem - 1;
                if &exec.bindings[stage].roots[bank as usize]
                    [first_word as usize..first_word as usize + n]
                    != &words[..n]
                {
                    exec.bindings[stage].roots[bank as usize]
                        .set_slice(first_word as usize, &words[..n]);
                }
            }
        }
        Cmd::SetTargets {
            color_start,
            color_count,
            depth_idx,
        } => {
            let colors = list.opt_textures
                [color_start as usize..color_start as usize + color_count as usize]
                .to_vec();
            let depth = if depth_idx != u32::MAX {
                list.opt_textures[depth_idx as usize].clone()
            } else {
                None
            };
            Arc::make_mut(&mut exec.graphics).targets = Some(make_targets(colors, depth));
            return Some(true);
        }
        Cmd::SetRateImage(idx) => {
            if idx == u32::MAX {
                if exec.graphics.rate_image != Some(None) {
                    Arc::make_mut(&mut exec.graphics).rate_image = Some(None);
                }
            } else {
                let rate = list.opt_textures[idx as usize]
                    .clone()
                    .map(super::graphics::RateImage::new);
                if exec.graphics.rate_image != Some(rate.clone()) {
                    Arc::make_mut(&mut exec.graphics).rate_image = Some(rate);
                }
            }
        }
        Cmd::BindBlendState(blend) => {
            if exec.graphics.blend[(blend & 7) as usize] != Some(blend) {
                Arc::make_mut(&mut exec.graphics).blend[(blend & 7) as usize] = Some(blend);
            }
        }
        Cmd::BindDepthStencilState(depth) => {
            if exec.graphics.depth != Some(depth) {
                Arc::make_mut(&mut exec.graphics).depth = Some(depth);
            }
        }
        Cmd::BindColorState(color) => {
            if exec.graphics.color != Some(color) {
                Arc::make_mut(&mut exec.graphics).color = Some(color);
            }
        }
        Cmd::BindChannelMaskState(m) => {
            if exec.graphics.channel_mask != Some(m) {
                Arc::make_mut(&mut exec.graphics).channel_mask = Some(m);
            }
        }
        Cmd::BindPolygonState(p) => {
            if exec.graphics.polygon != Some(p) {
                Arc::make_mut(&mut exec.graphics).polygon = Some(p);
            }
        }
        Cmd::BindMultisampleAlphaToCoverage(v) => {
            if exec.graphics.alpha_to_coverage != Some(v) {
                Arc::make_mut(&mut exec.graphics).alpha_to_coverage = Some(v);
            }
        }
        Cmd::BindVertexBuffers {
            first,
            count,
            range_idx,
        } => {
            let src = &list.ranges[range_idx as usize..range_idx as usize + count as usize];
            if exec.graphics.vertices[first as usize..first as usize + count as usize]
                .iter()
                .zip(src)
                .any(|(d, &r)| *d != Some(r))
            {
                for (dst, &range) in Arc::make_mut(&mut exec.graphics).vertices
                    [first as usize..first as usize + count as usize]
                    .iter_mut()
                    .zip(src)
                {
                    *dst = Some(range);
                }
            }
        }
        Cmd::BindVertexBuffer1 { slot, range } => {
            if exec.graphics.vertices[slot as usize] != Some(range) {
                Arc::make_mut(&mut exec.graphics).vertices[slot as usize] = Some(range);
            }
        }
        Cmd::BindVertexAttribState(off) => {
            let raw = &list.bytes[off as usize..off as usize + 64];
            let mut attrs = [0u32; 16];
            for (dst, chunk) in attrs.iter_mut().zip(raw.chunks_exact(4)) {
                *dst = u32::from_le_bytes(chunk.try_into().unwrap());
            }
            if exec.graphics.attributes != Some(attrs) {
                Arc::make_mut(&mut exec.graphics).attributes = Some(attrs);
            }
        }
        Cmd::BindVertexStreamState(off) => {
            let raw = &list.bytes[off as usize..off as usize + 128];
            let mut streams = [Stream::default(); 16];
            for (dst, chunk) in streams.iter_mut().zip(raw.chunks_exact(8)) {
                *dst = Stream {
                    stride: u32::from_le_bytes(chunk[..4].try_into().unwrap()),
                    divisor: u32::from_le_bytes(chunk[4..].try_into().unwrap()),
                };
            }
            if exec.graphics.streams != Some(streams) {
                Arc::make_mut(&mut exec.graphics).streams = Some(streams);
            }
        }
        Cmd::SetViewport(v) => {
            if !opt_f32_arr_bits_eq(exec.graphics.viewport, v) {
                Arc::make_mut(&mut exec.graphics).viewport = Some(v);
            }
        }
        Cmd::SetScissor(s) => {
            if exec.graphics.scissor != Some(s) {
                Arc::make_mut(&mut exec.graphics).scissor = Some(s);
            }
        }
        Cmd::SetDepthRange(r) => {
            if !opt_f32_arr_bits_eq(exec.graphics.depth_range, r) {
                Arc::make_mut(&mut exec.graphics).depth_range = Some(r);
            }
        }
        Cmd::SetDepthBounds(b) => {
            if exec.graphics.depth_bounds != Some(b) {
                Arc::make_mut(&mut exec.graphics).depth_bounds = Some(b);
            }
        }
        Cmd::SetRenderMode(mode) => {
            let disabled = mode == RenderMode::Disabled;
            exec.render_disabled = disabled;
            if exec.graphics.render_disabled() != disabled {
                Arc::make_mut(&mut exec.graphics).render_mode = Some(mode);
            }
            match mode {
                RenderMode::Conditional(cond) => {
                    exec.predicate = Some(cond);
                    exec.gate = None;
                }
                RenderMode::Enabled | RenderMode::Disabled => {
                    exec.predicate = None;
                    exec.gate = None;
                }
            }
        }
        Cmd::SetPalette { index, word } => {
            if exec.graphics.palettes[index as usize] != Some(word) {
                Arc::make_mut(&mut exec.graphics).palettes[index as usize] = Some(word);
            }
        }
        Cmd::SetBlendColor(c) => {
            if !opt_f32_arr_bits_eq(exec.graphics.blend_color, c) {
                Arc::make_mut(&mut exec.graphics).blend_color = Some(c);
            }
        }
        Cmd::SetAlphaRef(v) => {
            if !opt_f32_bits_eq(exec.graphics.alpha_ref, v) {
                Arc::make_mut(&mut exec.graphics).alpha_ref = Some(v);
            }
        }
        Cmd::SetLineWidth(v) => {
            if !opt_f32_bits_eq(exec.graphics.line_width, v) {
                Arc::make_mut(&mut exec.graphics).line_width = Some(v);
            }
        }
        Cmd::SetPointSize(v) => {
            if !opt_f32_bits_eq(exec.graphics.point_size, v) {
                Arc::make_mut(&mut exec.graphics).point_size = Some(v);
            }
        }
        Cmd::SetDepthBias(v) => {
            if !opt_f32_arr_bits_eq(exec.graphics.depth_bias, v) {
                Arc::make_mut(&mut exec.graphics).depth_bias = Some(v);
            }
        }
        Cmd::SetStencil { field, faces, val } => {
            let changed = (0..2).any(|face| {
                (faces & (1 << face)) != 0 && exec.graphics.stencil[face][field as usize] != val
            });
            if changed {
                let g = Arc::make_mut(&mut exec.graphics);
                for face in 0..2 {
                    if faces & (1 << face) != 0 {
                        g.stencil[face][field as usize] = val;
                    }
                }
            }
        }
        Cmd::SetRasterDiscard(v) => {
            if exec.graphics.raster_discard != Some(v) {
                Arc::make_mut(&mut exec.graphics).raster_discard = Some(v);
            }
        }
        Cmd::SetDepthClamp(v) => {
            if exec.graphics.depth_clamp != Some(v) {
                Arc::make_mut(&mut exec.graphics).depth_clamp = Some(v);
            }
        }
        Cmd::SetRateViewport(v) => {
            if exec.graphics.rate_viewport != Some(v) {
                Arc::make_mut(&mut exec.graphics).rate_viewport = Some(v);
            }
        }
        Cmd::SetRestart(v) => {
            if exec.graphics.restart != Some(v) {
                Arc::make_mut(&mut exec.graphics).restart = Some(v);
            }
        }
        Cmd::SetGeometryMode(v) => {
            if exec.graphics.geometry_mode != Some(v) {
                Arc::make_mut(&mut exec.graphics).geometry_mode = Some(v);
            }
        }
        Cmd::SetSampleMask(v) => {
            if exec.graphics.sample_mask != Some(v) {
                Arc::make_mut(&mut exec.graphics).sample_mask = Some(v);
            }
        }
        Cmd::SetPatchSize(v) => {
            if exec.graphics.patch_size != Some(v) {
                Arc::make_mut(&mut exec.graphics).patch_size = Some(v);
            }
        }
        _ => return None,
    }
    Some(false)
}

fn exec_barrier(barrier: nvn::Barrier, guest: &mut GuestDevice) -> Result<(), BootFault> {
    let global = barrier.global_scope();
    let aliases = guest.resources.aliases();
    guest
        .device
        .record_direct(|rec| {
            if global {
                aliases
                    .flush_direct_uses(rec, &[])
                    .map_err(|e| nvn::Error::Loader(format!("{e:?}")))?;
            }
            rec.barrier(barrier)?;
            Ok(())
        })
        .map_err(fault)
}

fn exec_sample_reset(queue: &Queue, guest: &mut GuestDevice) -> Result<(), BootFault> {
    if let Some(samples) = &queue.samples {
        guest
            .device
            .record_direct(|rec| rec.sample_reset(samples))
            .map_err(fault)?;
    }
    Ok(())
}

fn exec_sample_report(
    addr: u64,
    queue: &mut Queue,
    guest: &mut GuestDevice,
) -> Result<(), BootFault> {
    if let Some(samples) = &queue.samples {
        let prep = guest.device.preparation();
        let exec = &mut queue.exec;
        guest
            .device
            .record_direct(|rec| {
                exec.record_sample_report_fast(&prep, rec, samples, addr)
                    .map_err(|e| nvn::Error::Loader(format!("{e:?}")))
            })
            .map_err(fault)?;
        queue
            .exec
            .note_raw_write_cached(&prep, &guest.resources, addr, 16);
    }
    Ok(())
}

fn exec_timestamp(
    address: u64,
    top: bool,
    queue: &mut Queue,
    guest: &mut GuestDevice,
) -> Result<(), BootFault> {
    let prep = guest.device.preparation();
    let exec = &mut queue.exec;
    guest
        .device
        .record_direct(|rec| {
            exec.record_timestamp_fast(&prep, rec, address, top)
                .map_err(|e| nvn::Error::Loader(format!("{e:?}")))
        })
        .map_err(fault)?;
    queue
        .exec
        .note_raw_write_cached(&prep, &guest.resources, address, 16);
    Ok(())
}

fn exec_upload_uniform(
    list: &RecordedList,
    dst: u64,
    bytes_off: u32,
    len: u32,
    queue: &mut Queue,
    guest: &mut GuestDevice,
) -> Result<(), BootFault> {
    if len == 0 {
        return Ok(());
    }
    let bytes = &list.bytes[bytes_off as usize..bytes_off as usize + len as usize];
    let prep = guest.device.preparation();
    let slices = prep.binding_parts(dst, u64::from(len)).map_err(fault)?;
    guest
        .device
        .record_direct(|rec| {
            let mut pos = 0usize;
            for (_, slice) in &slices {
                let n = slice.size() as usize;
                rec.upload_physical(slice, &bytes[pos..pos + n])?;
                pos += n;
            }
            Ok(())
        })
        .map_err(fault)?;
    queue
        .exec
        .note_raw_write_cached(&prep, &guest.resources, dst, u64::from(len));
    Ok(())
}

pub(super) fn execute_cursor(
    cursor: &mut Cursor,
    guest: &mut GuestDevice,
    queue: &mut Queue,
    deferred: &FastHashMap<u64, u64>,
    space: &SharedSpace,
    owner: Option<&crate::graphics::native_backend::SharedDevice>,
) -> Result<StepOutcome, BootFault> {
    let modes = queue.device.modes()?;
    let mut step_cmds = 0u32;
    while let Some((list, cmd)) = cursor.next() {
        step_cmds += 1;
        let mut check_yield = step_cmds >= 32;
        if let Some(rp_boundary) = apply_state_cmd(&list, cmd, &mut queue.exec, deferred) {
            if rp_boundary {
                maybe_publish_prefix(guest, true)?;
            }
            if check_yield {
                step_cmds = 0;
                if owner.is_some_and(|o| o.has_gpu_waiters()) {
                    return Ok(StepOutcome::WaiterYield);
                }
            }
            continue;
        }
        match cmd {
            Cmd::Barrier(barrier) => {
                if barrier.global_scope() || barrier.guest_bits().unwrap_or(0) & (0x08 | 0x20) != 0
                {
                    queue.exec.invalidate_gates_all();
                }
                exec_barrier(barrier, guest)?;
            }
            Cmd::CounterSamplesReset => {
                queue.exec.next_sample_is_reset = None;
                exec_sample_reset(queue, guest)?;
            }
            Cmd::CounterSamplesReport(addr) => {
                queue.exec.next_sample_is_reset = None;
                queue.exec.invalidate_gates_range(addr, 16);
                exec_sample_report(addr, queue, guest)?;
            }
            Cmd::CounterTimestamp { address, top } => {
                queue.exec.invalidate_gates_range(address, 16);
                exec_timestamp(address, top, queue, guest)?;
            }
            Cmd::ClearBuffer { dst, size, word } => {
                queue.exec.invalidate_gates_range(dst, size);
                if size != 0 {
                    let slices = guest
                        .device
                        .preparation()
                        .binding_parts(dst, size)
                        .map_err(fault)?;
                    let aliases = guest.resources.aliases();
                    guest
                        .device
                        .record_direct(|rec| {
                            for (_, slice) in &slices {
                                rec.clear_physical(slice, word)?;
                            }
                            Ok(())
                        })
                        .map_err(fault)?;
                    if let Some((pool, range)) = guest.resources.pool_range_for_address(dst, size) {
                        aliases.mark_raw_write(pool, range);
                    }
                }
            }
            Cmd::CopyBuffer { src, dst, size } => {
                queue.exec.invalidate_gates_range(dst, size);
                if size != 0 {
                    let prep = guest.device.preparation();
                    let src_parts = prep.binding_parts(src, size).map_err(fault)?;
                    let dst_parts = prep.binding_parts(dst, size).map_err(fault)?;
                    let src_range = guest.resources.pool_range_for_address(src, size);
                    let dst_range = guest.resources.pool_range_for_address(dst, size);
                    let aliases = guest.resources.aliases();
                    guest
                        .device
                        .record_direct(|rec| {
                            if let Some((pool, range)) = &src_range {
                                let _ = aliases.sync_pool_range_to_raw(rec, *pool, range.clone());
                            }
                            if src_parts.len() == 1 && dst_parts.len() == 1 {
                                rec.copy_physical(&src_parts[0].1, &dst_parts[0].1, size)?;
                            } else {
                                let mut s_off = 0u64;
                                let mut d_off = 0u64;
                                let mut si = 0usize;
                                let mut di = 0usize;
                                let mut rem = size;
                                while rem > 0 {
                                    let (_, sp) = &src_parts[si];
                                    let (_, dp) = &dst_parts[di];
                                    let chunk = rem.min(sp.size() - s_off).min(dp.size() - d_off);
                                    rec.copy_physical(
                                        &sp.slice(s_off, chunk)?,
                                        &dp.slice(d_off, chunk)?,
                                        chunk,
                                    )?;
                                    rem -= chunk;
                                    s_off += chunk;
                                    d_off += chunk;
                                    if s_off == sp.size() {
                                        si += 1;
                                        s_off = 0;
                                    }
                                    if d_off == dp.size() {
                                        di += 1;
                                        d_off = 0;
                                    }
                                }
                            }
                            Ok(())
                        })
                        .map_err(fault)?;
                    if let Some((pool, range)) = dst_range {
                        aliases.mark_raw_write(pool, range);
                    }
                }
            }
            Cmd::UploadUniform {
                dst,
                bytes_off,
                len,
            } => {
                queue.exec.invalidate_gates_range(dst, u64::from(len));
                exec_upload_uniform(&list, dst, bytes_off, len, queue, guest)?;
            }
            Cmd::Clear(idx) => {
                if !queue.exec.render_disabled {
                    let gate = queue
                        .exec
                        .ensure_gate(cursor, &queue.work, &mut guest.device)?;
                    let clear = list.clears[idx as usize];
                    let graphics = queue.exec.graphics.as_ref();
                    let aliases = guest.resources.aliases();
                    guest
                        .device
                        .prep_and_record(|prep, rec| {
                            rec.set_predicate(gate.as_ref());
                            clear
                                .record(graphics, modes, prep, aliases, rec)
                                .map_err(|e| nvn::Error::Loader(format!("{e:?}")))
                        })
                        .map_err(fault)?;
                }
            }
            Cmd::TextureCopy(idx) => {
                let copy = &list.tex_copies[idx as usize];
                let strides = queue.exec.strides;
                let resources = &guest.resources;
                guest
                    .device
                    .prep_and_record(|prep, rec| {
                        copy.encode(prep, resources, rec, strides)
                            .map_err(|e| nvn::Error::Loader(format!("{e:?}")))
                    })
                    .map_err(fault)?;
            }
            Cmd::Draw(draw) => {
                check_yield = true;
                if !draw.empty() && !queue.exec.render_disabled {
                    if let Some(outcome) =
                        execute_draw_chunk(draw, modes, cursor, guest, queue, deferred, space)?
                    {
                        match outcome {
                            StepOutcome::WaitSubmission(receipt) => {
                                cursor.rewind_one();
                                return Ok(StepOutcome::WaitSubmission(receipt));
                            }
                            StepOutcome::CameraPending { receipt, marker } => {
                                return Ok(StepOutcome::CameraPending { receipt, marker });
                            }
                            _ => {}
                        }
                    }
                }
            }
            Cmd::Dispatch(groups) => {
                check_yield = true;
                queue.exec.invalidate_gates_all();
                execute_dispatch(Some(groups), None, guest, queue, space)?;
                maybe_publish_prefix(guest, false)?;
            }
            Cmd::DispatchIndirect(addr) => {
                check_yield = true;
                queue.exec.invalidate_gates_all();
                execute_dispatch(None, Some(addr), guest, queue, space)?;
                maybe_publish_prefix(guest, false)?;
            }
            Cmd::FenceSync(idx) => {
                let sync = &list.syncs[idx as usize];
                let issue = Issue::pending();
                sync.fence(issue.clone())?;
                guest.commands.pending_issues.push(issue);
            }
            Cmd::WaitSync(idx) => {
                queue.exec.invalidate_gates_all();
                let sync = &list.syncs[idx as usize];
                if let Some(issue) = sync.issue()? {
                    match issue.receipt()? {
                        Some(None) => {}
                        Some(Some(sub)) => {
                            if !sub.completed().map_err(fault)? {
                                guest.device.defer_graphics_wait(&sub).map_err(fault)?;
                            }
                        }
                        None => {
                            let same_open =
                                guest.commands.pending_issues.iter().any(|p| p.same(&issue));
                            if !same_open {
                                cursor.rewind_one();
                                return Ok(StepOutcome::WaitSync);
                            }
                        }
                    }
                }
            }
            Cmd::EventWait(idx) => {
                queue.exec.invalidate_gates_all();
                let action = &list.events[idx as usize];
                match action.check_wait(&guest.commands.shared_events, space)? {
                    events::WaitCheck::Ready => {}
                    events::WaitCheck::Blocked => {
                        cursor.rewind_one();
                        return Ok(StepOutcome::WaitEvent);
                    }
                    events::WaitCheck::FlushAndWait => {
                        cursor.rewind_one();
                        if let Some(receipt) = guest.commands.flush_open_batch(&mut guest.device)? {
                            return Ok(StepOutcome::WaitSubmission(receipt));
                        }
                        return Ok(StepOutcome::WaitEvent);
                    }
                    events::WaitCheck::WaitHost(receipt) => {
                        cursor.rewind_one();
                        return Ok(StepOutcome::WaitSubmission(receipt));
                    }
                }
            }
            Cmd::EventSignal(idx) => {
                queue.exec.invalidate_gates_all();
                let super::events::Action::Signal { word, add, value } = &list.events[idx as usize]
                else {
                    unreachable!();
                };
                let slice = word.signal_storage(&guest.device, space)?;
                guest
                    .device
                    .record_direct(|rec| rec.event_signal(&slice, *add, *value))
                    .map_err(fault)?;
                guest
                    .commands
                    .shared_events
                    .note_device_signal(word.address(), if *add { None } else { Some(*value) });
                if guest
                    .commands
                    .queues
                    .values()
                    .any(|other| !other.work.is_empty())
                {
                    return Ok(StepOutcome::SignalYield);
                }
            }
            Cmd::CallList(idx) => {
                cursor.push_call(list.lists[idx as usize].clone());
            }
            other => {
                debug_assert!(apply_state_cmd(&list, other, &mut queue.exec, deferred).is_none());
            }
        }
        if check_yield {
            step_cmds = 0;
            if owner.is_some_and(|o| o.has_gpu_waiters()) {
                return Ok(StepOutcome::WaiterYield);
            }
        }
    }
    Ok(StepOutcome::Done)
}

pub(super) fn draw_launch(
    next: super::draw_args::Draw,
    slot: usize,
    initial: usize,
) -> (Launch, u32) {
    use super::draw_args::Command;
    let mut driver = [0u32; 6];
    driver[0] = match next.command {
        Command::Direct { first_instance, .. } | Command::Indexed { first_instance, .. } => {
            first_instance
        }
        _ => 0,
    };
    let first = if let Command::Mesh { first, groups } = next.command {
        driver[2..5].copy_from_slice(&groups);
        first
    } else {
        0
    };
    driver[5] = if slot == initial { first } else { 0 };
    let launch = match next.command {
        Command::Indirect { .. } => Launch::GraphicsIndirect(driver),
        Command::MeshIndirect {
            one_dimensional, ..
        } => Launch::MeshIndirect {
            first_in_driver: one_dimensional && slot == initial,
            first_in_root: one_dimensional && slot >= 6,
        },
        _ => Launch::Graphics(driver),
    };
    (launch, if slot >= 6 { first } else { 0 })
}

#[inline]
fn slice_range(slice: &nvn::PhysicalSlice) -> (u64, u64) {
    let lo = slice.address();
    (lo, lo.saturating_add(slice.size()))
}

#[inline]
fn ranges_overlap(lo: u64, hi: u64, ranges: &[(u64, u64)]) -> bool {
    ranges.iter().any(|&(r_lo, r_hi)| lo < r_hi && r_lo < hi)
}

#[allow(clippy::too_many_arguments)]
fn try_hoist_rp_prefix(
    ops: &[ChunkOp],
    start_op: usize,
    hoisted: &mut [bool],
    chunk: &mut super::prep_pool::PreparedChunk,
    queue: &mut Queue,
    prep: &nvn::Preparation,
    guest: &mut GuestDevice,
) -> Result<(), BootFault> {
    let mut has_candidate = false;
    for op in &ops[start_op..] {
        match op {
            ChunkOp::Draw { indirect, .. } => {
                if *indirect {
                    has_candidate = true;
                    break;
                }
            }
            ChunkOp::UploadUniform { .. } => {
                has_candidate = true;
                break;
            }
            ChunkOp::SampleReset | ChunkOp::SampleReport(_) | ChunkOp::Timestamp { .. } => {}
            ChunkOp::Barrier(_) | ChunkOp::MaybePublish => break,
        }
    }
    if !has_candidate {
        return Ok(());
    }

    let mut run_targets: Option<SmallVec<[u64; 10]>> = None;
    let mut prior_spans: SmallVec<[(u64, u64); 32]> = SmallVec::new();
    let mut prior_span_min = u64::MAX;
    let mut prior_span_max = 0u64;
    let mut prior_writes: SmallVec<[(u64, u64); 8]> = SmallVec::new();
    let mut prior_write_min = u64::MAX;
    let mut prior_write_max = 0u64;
    let mut prior_guest_reads: SmallVec<[(u64, u64); 32]> = SmallVec::new();
    let mut prior_guest_read_min = u64::MAX;
    let mut prior_guest_read_max = 0u64;
    let mut prior_guest_writes: SmallVec<[(u64, u64); 8]> = SmallVec::new();
    let mut prior_guest_write_min = u64::MAX;
    let mut prior_guest_write_max = 0u64;

    let push_bounded = |vec: &mut SmallVec<[(u64, u64); 32]>,
                        min_v: &mut u64,
                        max_v: &mut u64,
                        item: (u64, u64)| {
        *min_v = (*min_v).min(item.0);
        *max_v = (*max_v).max(item.1);
        vec.push(item);
    };
    let push_bounded_8 = |vec: &mut SmallVec<[(u64, u64); 8]>,
                          min_v: &mut u64,
                          max_v: &mut u64,
                          item: (u64, u64)| {
        *min_v = (*min_v).min(item.0);
        *max_v = (*max_v).max(item.1);
        vec.push(item);
    };

    for (rel, op) in ops[start_op..].iter().enumerate() {
        let j = start_op + rel;
        match op {
            ChunkOp::Draw { draw_idx, .. } => {
                let Some(p) = chunk.get_ok(*draw_idx) else {
                    break;
                };
                if p.origin.is_some() || p.composite.is_some() {
                    break;
                }
                if let Some(ref expected) = run_targets {
                    if p.targets.as_slice() != expected.as_slice() {
                        break;
                    }
                } else {
                    run_targets = Some(p.targets.clone());
                }
                if !p.patches.is_empty()
                    && !p.patches.iter().any(|(src, _, _)| {
                        let (lo, hi) = slice_range(src);
                        lo < prior_write_max
                            && prior_write_min < hi
                            && ranges_overlap(lo, hi, &prior_writes)
                    })
                {
                    guest
                        .device
                        .record_direct(|rec| {
                            for (src, dst, len) in &p.patches {
                                rec.patch_draw_operand(src, dst, *len)?;
                            }
                            Ok(())
                        })
                        .map_err(fault)?;
                    for (src, dst, _) in &p.patches {
                        push_bounded(
                            &mut prior_spans,
                            &mut prior_span_min,
                            &mut prior_span_max,
                            slice_range(src),
                        );
                        let dst_entry = slice_range(dst);
                        push_bounded_8(
                            &mut prior_writes,
                            &mut prior_write_min,
                            &mut prior_write_max,
                            dst_entry,
                        );
                        push_bounded(
                            &mut prior_spans,
                            &mut prior_span_min,
                            &mut prior_span_max,
                            dst_entry,
                        );
                    }
                    hoisted[j] = true;
                }
                if p.packet.global_writes {
                    break;
                }
                for s in p.draw.inputs() {
                    push_bounded(
                        &mut prior_spans,
                        &mut prior_span_min,
                        &mut prior_span_max,
                        slice_range(s),
                    );
                }
                for &(a, b) in &p.read_guest_ranges {
                    push_bounded(
                        &mut prior_guest_reads,
                        &mut prior_guest_read_min,
                        &mut prior_guest_read_max,
                        (a, b),
                    );
                }
            }
            ChunkOp::UploadUniform {
                dst,
                list,
                bytes_off,
                len,
            } => {
                let len_u64 = u64::from(*len);
                if len_u64 == 0 {
                    hoisted[j] = true;
                    continue;
                }
                let end = dst.saturating_add(len_u64);
                let hit_guest_read = *dst < prior_guest_read_max
                    && prior_guest_read_min < end
                    && ranges_overlap(*dst, end, &prior_guest_reads);
                let hit_guest_write = *dst < prior_guest_write_max
                    && prior_guest_write_min < end
                    && ranges_overlap(*dst, end, &prior_guest_writes);
                if hit_guest_read || hit_guest_write {
                    break;
                }
                let slices = prep.binding_parts(*dst, len_u64).map_err(fault)?;
                if slices.iter().any(|(_, s)| {
                    let (lo, hi) = slice_range(s);
                    let hit_span = lo < prior_span_max
                        && prior_span_min < hi
                        && ranges_overlap(lo, hi, &prior_spans);
                    let hit_write = lo < prior_write_max
                        && prior_write_min < hi
                        && ranges_overlap(lo, hi, &prior_writes);
                    hit_span || hit_write
                }) {
                    break;
                }
                let bytes = &list.bytes[*bytes_off as usize..*bytes_off as usize + *len as usize];
                guest
                    .device
                    .record_direct(|rec| {
                        let mut pos = 0usize;
                        for (_, slice) in &slices {
                            let n = slice.size() as usize;
                            rec.upload_physical(slice, &bytes[pos..pos + n])?;
                            pos += n;
                        }
                        Ok(())
                    })
                    .map_err(fault)?;
                queue
                    .exec
                    .note_raw_write_cached(&prep, &guest.resources, *dst, len_u64);
                push_bounded_8(
                    &mut prior_guest_writes,
                    &mut prior_guest_write_min,
                    &mut prior_guest_write_max,
                    (*dst, end),
                );
                for (_, slice) in &slices {
                    let entry = slice_range(slice);
                    push_bounded_8(
                        &mut prior_writes,
                        &mut prior_write_min,
                        &mut prior_write_max,
                        entry,
                    );
                    push_bounded(
                        &mut prior_spans,
                        &mut prior_span_min,
                        &mut prior_span_max,
                        entry,
                    );
                }
                hoisted[j] = true;
            }
            ChunkOp::SampleReset => {}
            ChunkOp::SampleReport(addr) => {
                push_bounded_8(
                    &mut prior_guest_writes,
                    &mut prior_guest_write_min,
                    &mut prior_guest_write_max,
                    (*addr, addr.saturating_add(16)),
                );
            }
            ChunkOp::Timestamp { address, .. } => {
                push_bounded_8(
                    &mut prior_guest_writes,
                    &mut prior_guest_write_min,
                    &mut prior_guest_write_max,
                    (*address, address.saturating_add(16)),
                );
            }
            ChunkOp::Barrier(_) | ChunkOp::MaybePublish => break,
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn push_draw_task(
    draw: super::draw_args::Draw,
    cursor: &Cursor,
    device: &mut nvn::Device,
    shaders: &guest_shaders::State,
    scene_enabled: bool,
    queue: &mut Queue,
    submitter: &mut super::prep_pool::ChunkSubmitter<'_>,
    draw_count: &mut usize,
    ops: &mut Vec<ChunkOp>,
    has_hoistable: &mut bool,
) -> Result<bool, BootFault> {
    let prep = device.preparation();
    let gate = queue.exec.ensure_gate(cursor, &queue.work, device)?;
    let sample_policy = if queue.samples.is_some() {
        let skip = *queue
            .exec
            .next_sample_is_reset
            .get_or_insert_with(|| scan_next_sample_is_reset(cursor, &queue.work));
        if skip {
            SamplePolicy::Skip
        } else {
            SamplePolicy::Precise
        }
    } else {
        SamplePolicy::Skip
    };

    let indirect = matches!(
        draw.command,
        super::draw_args::Command::Indirect { .. } | super::draw_args::Command::MeshIndirect { .. }
    );
    *has_hoistable |= indirect;

    let mesh = draw.topology.is_none();
    let task_src = (mesh && queue.exec.graphics.geometry_mode() == Some(1))
        .then(|| queue.exec.sources[6].as_ref())
        .flatten()
        .cloned();
    let mesh_src = mesh
        .then(|| queue.exec.sources[7].as_ref())
        .flatten()
        .cloned();
    let vert_src = (!mesh)
        .then(|| queue.exec.sources[0].as_ref())
        .flatten()
        .cloned();
    let frag_src = queue.exec.sources[1].clone();
    let initial = if task_src.is_some() { 6 } else { 7 };

    let alpha_flags = (queue.exec.graphics.color().unwrap_or(COLOR) >> 12) & 15;
    let alpha_test = !matches!(alpha_flags, 0 | 8);
    let alpha_reference = queue
        .exec
        .graphics
        .alpha_ref()
        .unwrap_or_default()
        .to_bits();
    let mut base_words = queue.exec.pool_words(&prep)?;
    base_words.flags = alpha_flags;
    base_words.alpha_reference = alpha_reference;

    let writes_global = [&vert_src, &frag_src, &task_src, &mesh_src]
        .into_iter()
        .flatten()
        .any(|s| source_may_write_global(s));
    let scene_stop = scene_enabled
        && (frag_src
            .as_ref()
            .is_some_and(|s| shaders.has_scene_marker(s).unwrap_or(false))
            || vert_src
                .as_ref()
                .is_some_and(|s| s.scene_postprocess_stage().is_ok_and(|p| p.is_some())));

    let bindings = [
        vert_src.is_some().then(|| queue.exec.bindings[0].clone()),
        frag_src.is_some().then(|| queue.exec.bindings[1].clone()),
        task_src.is_some().then(|| queue.exec.bindings[6].clone()),
        mesh_src.is_some().then(|| queue.exec.bindings[7].clone()),
    ];
    let draw_idx = *draw_count;
    *draw_count += 1;
    submitter.push(DrawPrepTask {
        draw,
        graphics: queue.exec.graphics.clone(),
        sources: [vert_src, frag_src, task_src, mesh_src],
        bindings,
        texture_pool: queue.exec.texture_pool.clone(),
        base_words,
        alpha_test,
        initial,
        mesh,
    });
    ops.push(ChunkOp::Draw {
        draw_idx,
        gate,
        sample_policy,
        indirect,
    });
    if writes_global {
        queue.exec.invalidate_gates_all();
    }
    Ok(scene_stop)
}

fn execute_draw_chunk(
    first_draw: super::draw_args::Draw,
    modes: DeviceModes,
    cursor: &mut Cursor,
    guest: &mut GuestDevice,
    queue: &mut Queue,
    deferred: &FastHashMap<u64, u64>,
    space: &SharedSpace,
) -> Result<Option<StepOutcome>, BootFault> {
    let admitted_prep = guest.device.preparation().admit_mappings().map_err(fault)?;
    let ctx = Arc::new(PrepBatchCtx {
        shaders: guest.shaders.clone(),
        render: guest.commands.render.clone(),
        prep: admitted_prep.clone(),
        read_owners: Arc::new(guest.resources.read_owners()?),
        modes,
        scene_enabled: guest.scene.is_some(),
    });
    let mut submitter = guest.commands.prep_pool.begin_chunk(ctx);
    let mut draw_count = 0usize;
    let mut ops = Vec::with_capacity(256);
    let mut has_hoistable = false;
    let mut stop_after_draw = push_draw_task(
        first_draw,
        cursor,
        &mut guest.device,
        &guest.shaders,
        guest.scene.is_some(),
        queue,
        &mut submitter,
        &mut draw_count,
        &mut ops,
        &mut has_hoistable,
    )?;

    while !stop_after_draw && draw_count < DRAW_WINDOW {
        let Some((list_ref, cmd)) = cursor.peek_ref() else {
            break;
        };
        if let Some(rp_boundary) = apply_state_cmd(list_ref, cmd, &mut queue.exec, deferred) {
            cursor.advance();
            if rp_boundary {
                ops.push(ChunkOp::MaybePublish);
            }
            continue;
        }
        match cmd {
            Cmd::CallList(idx) => {
                let called = list_ref.lists[idx as usize].clone();
                cursor.advance();
                cursor.push_call(called);
            }
            Cmd::Draw(draw) => {
                cursor.advance();
                if !draw.empty() && !queue.exec.render_disabled {
                    stop_after_draw = push_draw_task(
                        draw,
                        cursor,
                        &mut guest.device,
                        &guest.shaders,
                        guest.scene.is_some(),
                        queue,
                        &mut submitter,
                        &mut draw_count,
                        &mut ops,
                        &mut has_hoistable,
                    )?;
                }
            }
            Cmd::UploadUniform {
                dst,
                bytes_off,
                len,
            } => {
                let list = (len != 0).then(|| list_ref.clone());
                cursor.advance();
                queue.exec.invalidate_gates_range(dst, u64::from(len));
                if let Some(list) = list {
                    has_hoistable = true;
                    ops.push(ChunkOp::UploadUniform {
                        dst,
                        list,
                        bytes_off,
                        len,
                    });
                }
            }
            Cmd::Barrier(barrier) if !barrier.global_scope() => {
                cursor.advance();
                if barrier.guest_bits().unwrap_or(0) & (0x08 | 0x20) != 0 {
                    queue.exec.invalidate_gates_all();
                }
                ops.push(ChunkOp::Barrier(barrier));
            }
            Cmd::CounterSamplesReset => {
                cursor.advance();
                queue.exec.next_sample_is_reset = None;
                ops.push(ChunkOp::SampleReset);
            }
            Cmd::CounterSamplesReport(addr) => {
                cursor.advance();
                queue.exec.next_sample_is_reset = None;
                queue.exec.invalidate_gates_range(addr, 16);
                ops.push(ChunkOp::SampleReport(addr));
            }
            Cmd::CounterTimestamp { address, top } => {
                cursor.advance();
                queue.exec.invalidate_gates_range(address, 16);
                ops.push(ChunkOp::Timestamp { address, top });
            }
            _ => break,
        }
    }

    let mut prepared_chunk = submitter.finish(
        &mut queue.exec.templates,
        &mut queue.exec.cached_vertex_layout,
        &mut queue.exec.rates,
    );
    // Predicate compares recorded during capture can close the preceding
    // pass. Publish it before waiting for the first prepared draw.
    if !guest.device.in_rp() {
        maybe_publish_prefix(guest, false)?;
    }
    let mut hoisted: SmallVec<[bool; 128]> = smallvec::smallvec![false; ops.len()];
    let samples = queue.samples.clone();

    let mut op_idx = 0usize;
    while op_idx < ops.len() {
        if matches!(ops[op_idx], ChunkOp::MaybePublish) {
            maybe_publish_prefix(guest, true)?;
            op_idx += 1;
            continue;
        }

        if let ChunkOp::Draw {
            draw_idx,
            gate,
            sample_policy,
            indirect: _,
        } = &ops[op_idx]
        {
            let draw_idx = *draw_idx;
            let prepared = match prepared_chunk.get_or_take_err(draw_idx) {
                Ok(p) => p,
                Err(e) => {
                    super::offload_drop((prepared_chunk, ops));
                    return Err(e);
                }
            };
            let has_origin = prepared.origin.is_some();
            let has_composite = prepared.composite.is_some();
            let same_targets_as_prev = !has_origin
                && guest.device.in_rp()
                && queue.exec.last_targets.as_slice() == prepared.targets.as_slice()
                && queue.exec.last_rate_id == prepared.rate_id;
            let needs_special = (has_hoistable && !same_targets_as_prev && !has_origin)
                || has_origin
                || has_composite;
            if needs_special {
                let gate = gate.clone();
                let sample_policy = *sample_policy;
                if has_hoistable && !same_targets_as_prev && !has_origin {
                    try_hoist_rp_prefix(
                        &ops,
                        op_idx,
                        &mut hoisted,
                        &mut prepared_chunk,
                        queue,
                        &admitted_prep,
                        guest,
                    )?;
                }
                let prepared = match prepared_chunk.get_or_take_err(draw_idx) {
                    Ok(p) => p,
                    Err(e) => {
                        super::offload_drop((prepared_chunk, ops));
                        return Err(e);
                    }
                };

                if let Some(marker) = &prepared.origin
                    && let Some(scene) = guest.scene.as_mut()
                {
                    let prep = marker.prepare(scene, &mut guest.device, &guest.resources, space)?;
                    match prep {
                        PreparedMarker::SlotBusy(receipt) => {
                            super::offload_drop((prepared_chunk, ops));
                            return Ok(Some(StepOutcome::WaitSubmission(receipt)));
                        }
                        other => {
                            guest
                                .device
                                .record_direct(|rec| {
                                    other
                                        .encode(scene, rec, &guest.resources)
                                        .map(|_| ())
                                        .map_err(|e| nvn::Error::Loader(format!("{e:?}")))
                                })
                                .map_err(fault)?;
                        }
                    }
                }

                let aliases = guest.resources.aliases();
                let patches_hoisted = hoisted[op_idx];
                guest
                    .device
                    .record_direct(|rec| {
                        rec.set_samples(samples.as_ref());
                        rec.set_predicate(gate.as_ref());
                        render::Cache::encode_draw(
                            prepared,
                            aliases,
                            rec,
                            sample_policy,
                            patches_hoisted,
                            same_targets_as_prev,
                        )
                        .map_err(|e| nvn::Error::Loader(format!("{e:?}")))
                    })
                    .map_err(fault)?;
                if !same_targets_as_prev {
                    queue.exec.last_targets.clear();
                    queue.exec.last_targets.extend_from_slice(&prepared.targets);
                    queue.exec.last_rate_id = prepared.rate_id;
                }

                if let Some(marker) = prepared_chunk.take_composite(draw_idx) {
                    let needs_flush = guest.scene.as_ref().is_some_and(|s| s.needs_origin_flush());
                    if needs_flush {
                        guest.commands.flush_open_batch(&mut guest.device)?;
                    }
                    if let Some(outcome) = run_post_marker(*marker, guest, space)? {
                        super::offload_drop((prepared_chunk, ops));
                        return Ok(Some(outcome));
                    }
                }
                op_idx += 1;
                continue;
            }
        }

        let prep = &admitted_prep;
        let dev = &mut guest.device;
        let resources = &guest.resources;
        let aliases = resources.aliases();
        dev.record_direct(|rec| -> Result<Result<(), BootFault>, nvn::Error> {
            while op_idx < ops.len() {
                match &ops[op_idx] {
                    ChunkOp::Draw {
                        draw_idx,
                        gate,
                        sample_policy,
                        indirect: _,
                    } => {
                        let draw_idx = *draw_idx;
                        let prepared = match prepared_chunk.get_or_take_err(draw_idx) {
                            Ok(p) => p,
                            Err(e) => return Ok(Err(e)),
                        };
                        let same_targets_as_prev = prepared.origin.is_none()
                            && rec.in_rp()
                            && queue.exec.last_targets.as_slice() == prepared.targets.as_slice()
                            && queue.exec.last_rate_id == prepared.rate_id;
                        if (has_hoistable && !same_targets_as_prev && prepared.origin.is_none())
                            || prepared.origin.is_some()
                            || prepared.composite.is_some()
                        {
                            break;
                        }
                        rec.set_samples(samples.as_ref());
                        rec.set_predicate(gate.as_ref());
                        if let Err(e) = render::Cache::encode_draw(
                            prepared,
                            aliases,
                            rec,
                            *sample_policy,
                            hoisted[op_idx],
                            same_targets_as_prev,
                        ) {
                            return Ok(Err(e));
                        }
                        if !same_targets_as_prev {
                            queue.exec.last_targets.clear();
                            queue.exec.last_targets.extend_from_slice(&prepared.targets);
                            queue.exec.last_rate_id = prepared.rate_id;
                        }
                    }
                    ChunkOp::UploadUniform {
                        dst,
                        list,
                        bytes_off,
                        len,
                    } => {
                        if !hoisted[op_idx] && *len != 0 {
                            let bytes = &list.bytes
                                [*bytes_off as usize..*bytes_off as usize + *len as usize];
                            let slices = prep.binding_parts(*dst, u64::from(*len))?;
                            let mut pos = 0usize;
                            for (_, slice) in &slices {
                                let n = slice.size() as usize;
                                rec.upload_physical(slice, &bytes[pos..pos + n])?;
                                pos += n;
                            }
                            queue.exec.note_raw_write_cached(
                                prep,
                                resources,
                                *dst,
                                u64::from(*len),
                            );
                        }
                    }
                    ChunkOp::Barrier(barrier) => {
                        if barrier.global_scope()
                            && let Err(e) = aliases.flush_direct_uses(rec, &[])
                        {
                            return Ok(Err(e));
                        }
                        rec.barrier(*barrier)?;
                    }
                    ChunkOp::SampleReset => {
                        if let Some(s) = &samples {
                            rec.sample_reset(s)?;
                        }
                    }
                    ChunkOp::SampleReport(addr) => {
                        if let Some(s) = &samples {
                            if let Err(e) =
                                queue.exec.record_sample_report_fast(prep, rec, s, *addr)
                            {
                                return Ok(Err(e));
                            }
                            queue.exec.note_raw_write_cached(prep, resources, *addr, 16);
                        }
                    }
                    ChunkOp::Timestamp { address, top } => {
                        if let Err(e) = queue.exec.record_timestamp_fast(prep, rec, *address, *top)
                        {
                            return Ok(Err(e));
                        }
                        queue
                            .exec
                            .note_raw_write_cached(prep, resources, *address, 16);
                    }
                    ChunkOp::MaybePublish => break,
                }
                op_idx += 1;
            }
            Ok(Ok(()))
        })
        .map_err(fault)??;
    }

    super::offload_drop((prepared_chunk, ops));
    maybe_publish_prefix(guest, false)?;
    Ok(None)
}

pub(super) fn run_post_marker(
    marker: Marker,
    guest: &mut GuestDevice,
    space: &SharedSpace,
) -> Result<Option<StepOutcome>, BootFault> {
    let Some(mut scene) = guest.scene.take() else {
        return Ok(None);
    };
    let prep = marker.prepare(&mut scene, &mut guest.device, &guest.resources, space);
    let prep = match prep {
        Ok(p) => p,
        Err(e) => {
            guest.scene = Some(scene);
            return Err(e);
        }
    };
    let publishes_canvas = match prep {
        PreparedMarker::CameraPending(receipt) => {
            guest.scene = Some(scene);
            return Ok(Some(StepOutcome::CameraPending { receipt, marker }));
        }
        other => {
            let res = guest.device.record_direct(|rec| {
                other
                    .encode(&mut scene, rec, &guest.resources)
                    .map_err(|e| nvn::Error::Loader(format!("{e:?}")))
            });
            match res {
                Ok(pub_canvas) => pub_canvas,
                Err(e) => {
                    guest.scene = Some(scene);
                    return Err(fault(e));
                }
            }
        }
    };
    if publishes_canvas {
        let receipt = guest
            .commands
            .flush_open_batch(&mut guest.device)?
            .ok_or_else(|| fault("FSR published canvas without native submission"))?;
        scene.accepted(&mut guest.device, receipt)?;
    }
    guest.scene = Some(scene);
    Ok(None)
}

fn execute_dispatch(
    direct_groups: Option<[u32; 3]>,
    indirect_addr: Option<u64>,
    guest: &mut GuestDevice,
    queue: &mut Queue,
    space: &SharedSpace,
) -> Result<(), BootFault> {
    let source = queue.exec.sources[5]
        .clone()
        .ok_or_else(|| fault("NVN dispatch has no compute program in its resolved queue state"))?;
    let launch = match direct_groups {
        Some(groups) => Launch::Compute(groups),
        None => Launch::ComputeIndirect,
    };
    let tmpl = queue.exec.stage_template(&guest.shaders, &source, None)?;
    let words = queue.exec.pool_words(&guest.device.preparation())?;
    let read_owners = guest.resources.read_owners()?;
    let prepared = guest.shaders.capture_stage(
        &tmpl,
        &guest.device.preparation(),
        &read_owners,
        &queue.exec.bindings[5],
        launch,
        queue.exec.texture_pool.as_ref(),
        words,
    )?;
    let pipeline = guest.shaders.compute_pipeline(&guest.device, &prepared)?;
    let packet: ShaderPacket = prepared.single_stage();
    let indirect = indirect_addr
        .map(|addr| guest.device.binding(addr, 12).map_err(fault))
        .transpose()?;
    let aliases = guest.resources.aliases();
    guest
        .device
        .record_direct(|rec| {
            for image in &packet.storage_images {
                aliases
                    .prepare_image_use(rec, image.view.surface(), false)
                    .map_err(|e| nvn::Error::Loader(format!("{e:?}")))?;
            }
            aliases
                .flush_direct_uses(rec, &[])
                .map_err(|e| nvn::Error::Loader(format!("{e:?}")))?;
            if let Some(arguments) = indirect.as_ref() {
                if let Some(driver) = &prepared.indirect_driver {
                    let words = prepared.driver_copy_words;
                    if matches!(words, 0 | 0b111 | 0b101) {
                        rec.copy_physical(arguments, driver, 12)?;
                    } else {
                        let first = words.trailing_zeros();
                        let last = u8::BITS - words.leading_zeros();
                        let offset = u64::from(first) * 4;
                        let bytes = u64::from(last - first) * 4;
                        rec.copy_physical(
                            &arguments.slice(offset, bytes)?,
                            &driver.slice(offset, bytes)?,
                            bytes,
                        )?;
                    }
                }
                rec.dispatch_indirect(&pipeline, &packet, arguments)?;
            } else {
                rec.dispatch(&pipeline, &packet, direct_groups.unwrap())?;
            }
            for image in &packet.storage_images {
                if image.write {
                    aliases.note_image_write(image.view.surface());
                }
            }
            Ok(())
        })
        .map_err(fault)?;

    if guest.scene.is_some()
        && let Some(stage) = prepared.scene_stage()
    {
        let marker = Marker::Compute {
            stage,
            packet: prepared,
            pipeline,
            dispatch: match indirect {
                Some(args) => crate::graphics::native_scene::Dispatch::Indirect(args),
                None => crate::graphics::native_scene::Dispatch::Direct(direct_groups.unwrap()),
            },
        };
        let _ = run_post_marker(marker, guest, space)?;
    }
    Ok(())
}
