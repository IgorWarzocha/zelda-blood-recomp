//! Discover immutable compile work beyond a parked command. No guest operation
//! runs here; the real cursor and all live resource admission remain unchanged.
mod evidence;
use super::*;
use crate::native::replay::queue_state::QueueState;
use crate::record::{BindStateKind, Operand};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

const COMMANDS: usize = 4096;
const WAITING: usize = 64;
const OPERATIONS: usize = 32;

struct Waiting {
    cursor: usize,
    command: Body,
    bindings: Box<QueueState>,
    signal: Arc<AtomicBool>,
}

pub(super) struct Window {
    cursor: usize,
    stopped: bool,
    bindings: Box<QueueState>,
    waiting: Vec<Waiting>,
}

impl Window {
    pub(super) fn needs_attention(&self, current: usize, commands: usize) -> bool {
        self.waiting
            .iter()
            .any(|entry| entry.cursor > current && entry.signal.load(Ordering::Acquire))
            || (!self.stopped
                && self.cursor < commands.min(current.saturating_add(COMMANDS + 1))
                && self.waiting.len() < WAITING)
    }
}

impl Executor {
    pub(super) fn anticipate_submission(
        &mut self,
        runtime: &Runtime,
        commands: &crate::recording::Commands,
        current: usize,
        retained: &mut Option<Window>,
    ) {
        if retained
            .as_ref()
            .is_none_or(|window| current >= window.cursor)
        {
            *retained = Some(Window {
                cursor: current + 1,
                stopped: false,
                bindings: Box::new(QueueState::bindings(self)),
                waiting: Vec::new(),
            });
        }
        let window = retained.as_mut().unwrap();
        let mut original = QueueState::bindings(self);
        original.swap(self);
        let started = std::time::Instant::now();
        let end = commands.len().min(current.saturating_add(COMMANDS + 1));
        let before = window.cursor;
        let mut evidence = evidence::Evidence::default();
        let driver_progress = self.native_pipelines.anticipated_progress_ready();
        self.native_pipelines
            .poll_anticipated(&mut self.gpu, &mut self.native_pipeline_counts);
        window.waiting.retain(|entry| entry.cursor > current);
        let mut at = 0;
        while at < window.waiting.len() {
            let entry = &mut window.waiting[at];
            // A different prediction may finish before the slot donor this
            // command first observed. Refill on any actual driver return, not
            // just that first signal, without treating it as this job's result.
            if !driver_progress && !entry.signal.load(Ordering::Acquire) {
                at += 1;
                continue;
            }
            entry.bindings.swap(self);
            let result = self.anticipate_operation(runtime, &entry.command);
            entry.bindings.swap(self);
            if let Some(signal) = evidence.observe(result) {
                entry.signal = signal;
                at += 1;
            } else {
                window.waiting.remove(at);
            }
            if evidence.attempts >= OPERATIONS
                || started.elapsed() >= std::time::Duration::from_millis(8)
            {
                break;
            }
        }
        window.bindings.swap(self);
        while !window.stopped
            && window.cursor < end
            && evidence.attempts < OPERATIONS
            && window.waiting.len() < WAITING
            && started.elapsed() < std::time::Duration::from_millis(8)
        {
            if let Some((registers, count, _)) =
                commands.register_run(window.cursor, end - window.cursor)
            {
                self.apply_binding_registers(registers);
                window.cursor += count;
                continue;
            }
            let Some(command) = commands.get(window.cursor) else {
                break;
            };
            match command {
                Body::Draw(_)
                | Body::DrawIdx(_)
                | Body::DrawIdxInd(_)
                | Body::DrawMesh(_)
                | Body::DrawMeshInd(_)
                | Body::Dispatch(_)
                | Body::DispatchInd(_) => {
                    // Missing future facts are a skipped prediction, not a
                    // guest fault, fallback executable or readiness receipt.
                    if let Some(signal) =
                        evidence.observe(self.anticipate_operation(runtime, command))
                    {
                        window.waiting.push(Waiting {
                            cursor: window.cursor,
                            command: command.clone(),
                            bindings: Box::new(QueueState::bindings(self)),
                            signal,
                        });
                    }
                }
                Body::SignalEvent(_) | Body::WaitEvent(_) | Body::WaitSync(_) => {
                    // These records order execution and visibility, not code
                    // identity. Inspect no event word and perform no acquire:
                    // immutable_inputs still excludes guest UBO-derived facts.
                    evidence.synchronization += 1;
                }
                Body::Call(_) | Body::Jump(_) => {
                    evidence.stop = Some(command.op().name());
                    window.stopped = true;
                    break;
                }
                // Published Commands normally strips these structural markers.
                // Neither changes the binding shadow or authorizes execution.
                Body::Begin | Body::End => {}
                Body::BindState(bind) if bind.kind == BindStateKind::RecordingMode => {
                    let mode = u32::from_le_bytes(bind.bytes[..4].try_into().unwrap());
                    if mode > 4 {
                        evidence.stop = Some("invalid-recording-mode");
                        window.stopped = true;
                        break;
                    }
                    // The real cursor alone calls synchronize_engines. This
                    // owner interprets only the recorded scalar binding state.
                    self.recording_mode = mode;
                    evidence.engines += 1;
                }
                // These operations change bytes/ownership, never the immutable
                // binding shadow. Predictions use no guest UBO handle values.
                Body::CopyB2B(_)
                | Body::UpdateUb(_)
                | Body::CopyB2T(_)
                | Body::CopyT2B(_)
                | Body::CopyT2T(_)
                | Body::CopyStride(_)
                | Body::ClearBuf(_)
                | Body::ClearTex(_)
                | Body::ClearColor(_)
                | Body::ClearDs(_)
                | Body::DiscardColor(_)
                | Body::DiscardDs
                | Body::Barrier(_)
                | Body::ReportCounter(_)
                | Body::ResetCounter(_) => {}
                _ => {
                    if let Err(error) = self.anticipate_binding(runtime, command) {
                        evidence.stop = Some(command.op().name());
                        evidence.missing(error);
                        window.stopped = true;
                        break;
                    }
                }
            }
            window.cursor += 1;
        }
        window.bindings.swap(self);
        original.swap(self);
        if evidence.attempts != 0 || window.cursor != before || evidence.stop.is_some() {
            eprintln!(
                "nvn: native compile lookahead cursor={current} through={} commands_total={} operations={} deferred={} unavailable={} waiting={} synchronization_crossed={} engine_switches={} stopped={:?} first_missing={:?} elapsed_us={}; binding shadow only, no event acquire, guest operation or resource readiness",
                window.cursor,
                commands.len(),
                evidence.attempts,
                evidence.deferred,
                evidence.unavailable,
                window.waiting.len(),
                evidence.synchronization,
                evidence.engines,
                evidence.stop,
                evidence.first_missing,
                started.elapsed().as_micros()
            );
        }
    }

    fn anticipate_operation(&mut self, runtime: &Runtime, command: &Body) -> Result<(), Error> {
        match command {
            Body::Dispatch(_) | Body::DispatchInd(_) => self.anticipate_compute(runtime),
            _ => self.anticipate_graphics(runtime, command),
        }
    }

    fn anticipate_binding(&mut self, runtime: &Runtime, command: &Body) -> Result<(), Error> {
        match command {
            Body::BindProgram(binding) => self.bind_native_program(runtime, binding)?,
            Body::BindUbo(binding) => self.bind(binding, false)?,
            Body::BindSsbo(binding) => self.bind(binding, true)?,
            Body::SetTexPool(pool) => self.images.texture_pool = Some(pool.pool),
            Body::SetSampPool(pool) => self.images.sampler_pool = Some(pool.pool),
            Body::BindTex(binding) => self.bind_handles(binding, false, false)?,
            Body::BindImg(binding) => self.bind_handles(binding, true, false)?,
            Body::BindSamp(binding) => self.bind_handles(binding, false, true)?,
            Body::PushConst(push) => {
                let table = usize::try_from(push.table).map_err(|_| Error::Argument)?;
                let offset = usize::try_from(push.offset).map_err(|_| Error::Argument)? / 4;
                let count = usize::try_from(push.bytes).map_err(|_| Error::Argument)? / 4;
                let Operand::Immediate(words) = &push.words else {
                    return Err(Error::Argument);
                };
                let words = words.get(..count).ok_or(Error::Argument)?;
                let stages: &[usize] = if push.compute {
                    &[5]
                } else {
                    &[0, 1, 2, 3, 4, 6, 7]
                };
                for &stage in stages {
                    let target = self.roots[stage]
                        .get_mut(table)
                        .and_then(|root| root.get_mut(offset..offset.checked_add(count)?))
                        .ok_or(Error::Argument)?;
                    let changed = target != words;
                    target.copy_from_slice(words);
                    self.native_bank_bytes.roots_changed(stage, table, changed);
                }
            }
            _ if self.graphics_record(command)? => {}
            _ => return Err(Error::Argument),
        }
        Ok(())
    }

    fn anticipate_compute(&mut self, runtime: &Runtime) -> Result<(), Error> {
        let serial = self.program.ok_or(Error::Argument)?;
        let program = runtime.programs.get(&serial).ok_or(Error::Object(serial))?;
        let source = program
            .stages
            .iter()
            .find(|stage| stage.stage == shader::Stage::Compute)
            .and_then(|stage| stage.native.as_ref())
            .ok_or(Error::Argument)?;
        let product = self.anticipate_native_shader_product(runtime, source, Default::default())?;
        let key = product
            .product
            .compute_key
            .as_ref()
            .ok_or(Error::Argument)?;
        let Some(permit) = self
            .native_pipelines
            .reserve_anticipated(&mut self.gpu, key)?
        else {
            return Ok(());
        };
        let id = self.id()?;
        let options = crate::native::replay::native_shader::pipeline::compute_options(
            self.gpu.native_capabilities(),
        );
        self.native_pipelines
            .anticipate_compute(permit, key.clone(), id, product.product, options)
    }
}
