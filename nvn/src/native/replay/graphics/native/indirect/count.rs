//! Bound host expansion only when this command cannot change its count word.
use super::*;
use crate::native::DeviceSession;
use crate::native::{
    replay::{Range, native_shader::PointerReadCaller},
    virtual_pool::Span,
};

#[derive(Clone, Copy)]
pub(in crate::native::replay::graphics) struct Bound {
    pub(super) end: u32,
    pub(super) initial_stage: usize,
    command: (u64, u64, usize),
    cut: (u64, u64, u64),
    mapping: u64,
    span: Span,
    buffer: u64,
    version: u64,
    copies: u64,
}

fn revision(runtime: &DeviceSession) -> Result<Option<(u64, u64, u64)>, Error> {
    Ok(runtime
        .queued_input_revision()?
        .map(|(ticket, cpu, writes, _)| (ticket, cpu, writes)))
}

impl Bound {
    fn current(
        &self,
        executor: &Executor,
        runtime: &DeviceSession,
        count: g::IndirectBuffer,
    ) -> Result<bool, Error> {
        if executor.command_cursor != Some(self.command)
            || revision(runtime)? != Some(self.cut)
            || runtime.pool_catalog()?.mapping_generation() != self.mapping
            || count.buffer != self.buffer
            || count.offset != self.span.offset
            || runtime.native_content_version(self.span.serial, self.span.offset, 4)?
                != self.version
        {
            return Ok(false);
        }
        let Some(pool) = executor.memory.pools.get(&self.span.serial) else {
            return Ok(false);
        };
        Ok(pool.id == self.buffer
            && pool.shadow.input_copy_version(self.span.offset, 4)? == self.copies)
    }
}

fn overlaps(a: &Span, b: &Span) -> bool {
    let intersects = |x: u64, y: u64| x < y.saturating_add(b.size) && y < x.saturating_add(a.size);
    (a.serial == b.serial && intersects(a.offset, b.offset))
        || a.cpu_address
            .zip(b.cpu_address)
            .is_some_and(|(x, y)| intersects(x, y))
}

impl Executor {
    pub(super) fn native_mesh_count_bound(
        &mut self,
        runtime: &DeviceSession,
        draw: &DrawMeshIndirect,
        state: &Snapshot,
        count: g::IndirectBuffer,
        retained: Option<Bound>,
        transients: &mut Vec<u64>,
    ) -> Result<Option<Bound>, Error> {
        // Keep every conditional evaluation and its register effects on the
        // ordinary path. This helper runs only after the first real condition
        // and ordinary argument/count producer admission have succeeded.
        if state.condition.is_some() {
            return Ok(None);
        }
        if let Some(bound) = retained
            && bound.current(self, runtime, count)?
        {
            return Ok(Some(bound));
        }
        let Some(command) = self.command_cursor else {
            return Ok(None);
        };
        let Some(cut) = revision(runtime)? else {
            return Ok(None);
        };
        let sources = self.native_graphics_sources(runtime, state, true)?;
        let mut initial_stage = 7;
        for source in sources.iter() {
            let analysis = source.source.analysis().map_err(|error| {
                Error::Unsupported(format!("native mesh count source analysis: {error:?}"))
            })?;
            if (analysis.global_access | analysis.unresolved_global_access) & n::ACCESS_WRITE != 0
                || analysis
                    .images
                    .iter()
                    .any(|image| image.access & n::ACCESS_WRITE != 0)
            {
                return Ok(None);
            }
            if analysis.program.stage == n::Stage::Task {
                initial_stage = 6;
            }
        }
        let Some(targets) = state.targets.as_ref() else {
            return Ok(None);
        };
        let range = Range {
            address: draw.count_address.value(),
            size: 4,
        };
        // One catalogue loan fixes the full target envelopes and count's
        // physical/CPU aliases. A view's smaller rectangle is not sufficient.
        let catalog = runtime.pool_catalog()?;
        let mapping = catalog.mapping_generation();
        let spans = catalog.spans(range.address, range.size)?;
        let [span] = spans.as_slice() else {
            return Ok(None);
        };
        for attached in targets
            .color
            .iter()
            .take(targets.count as usize)
            .chain(std::iter::once(&targets.depth))
            .flatten()
        {
            let texture = runtime
                .shared
                .textures
                .get(&attached.serial.value())
                .ok_or(Error::Object(attached.serial.value()))?;
            let layout = texture.layout;
            let Ok(backing) = catalog.spans(texture.storage, layout.size) else {
                return Ok(None);
            };
            if backing.iter().any(|target| overlaps(span, target)) {
                return Ok(None);
            }
        }
        let span = *span;
        drop(catalog);
        let Some(pool) = self.memory.pools.get(&span.serial) else {
            return Ok(None);
        };
        let mut bound = Bound {
            end: 0,
            initial_stage,
            command,
            cut,
            mapping,
            span,
            buffer: count.buffer,
            version: runtime.native_content_version(span.serial, span.offset, 4)?,
            copies: pool.shadow.input_copy_version(span.offset, 4)?,
        };
        let bytes = if let Some(bytes) = self.queued_cpu_bytes::<4>(runtime, range)? {
            Some(bytes)
        } else {
            self.native_pointer_bytes::<4>(runtime, range, PointerReadCaller::IndirectDrawCount)?
        };
        let Some(bytes) = bytes else {
            // A multi-draw can otherwise prepare thousands of inactive slots.
            // Read only this proven immutable word, through the existing exact
            // physical/fault-checked continuation. Single launches keep the
            // entirely GPU-owned path when their count is unavailable on CPU.
            if draw.max_draws > 1 {
                self.request_native_pointer_reads(
                    runtime,
                    PointerReadCaller::IndirectDrawCount,
                    sources[0].source.identity(),
                    vec![range],
                    transients,
                )?;
            }
            return Ok(None);
        };
        if !bound.current(self, runtime, count)? {
            return Ok(None);
        }
        bound.end = u32::from_le_bytes(bytes).min(draw.max_draws as u32);
        Ok(Some(bound))
    }
}

pub(super) fn suppressed(max: u32, first: u32, count: u32) {
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
    static COMMANDS: AtomicU64 = AtomicU64::new(0);
    static SLOTS: AtomicU64 = AtomicU64::new(0);
    let slots = SLOTS.fetch_add(u64::from(max - first), Relaxed) + u64::from(max - first);
    let commands = COMMANDS.fetch_add(1, Relaxed) + 1;
    if commands.is_power_of_two() {
        eprintln!(
            "nvn: immutable mesh counts bounded_commands={commands} skipped_host_slots={slots} max={max} first_inactive={first} count={count}; inactive preparation omitted, active draws retain ordinary resources and GPU count checks"
        );
    }
}
