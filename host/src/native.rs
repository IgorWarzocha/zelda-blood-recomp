//! Host callbacks return to C before the compiled island unwinds guest frames.

use compiled_guest::{CallbackError, Event, Host, RunError};

use crate::{active, fault::BootFault};
pub(crate) mod statistics;

pub(crate) fn call(cpu: &mut cpu::Cpu, entry: u64, args: &[u64]) -> Result<u64, BootFault> {
    statistics::guest_entry();
    if args.len() > 8 {
        return Err(BootFault::Arguments);
    }
    cpu.x[..args.len()].copy_from_slice(args);
    let (native, overrides) =
        active::with_rest(|rest| (rest.native.clone(), rest.overrides.clone()));
    // SAFETY: the process owns the mappings until every native worker joins.
    // Each worker has its own CPU; callbacks never jump to an outer C root.
    let result = unsafe { native.enter(cpu, entry, &overrides, &mut Callbacks::new()) };
    if let Some(error) = active::with_rest(|rest| rest.error.take()) {
        return Err(error);
    }
    result.map_err(|error| {
        if !matches!(error, RunError::Stopped(_)) {
            active::with_rest(|rest| rest.workers.clone()).remember_fault(
                cpu,
                "native failure after C entry returned; pc/lr may have been restored".into(),
            );
        }
        match error {
            RunError::Stopped(code) => BootFault::Stopped {
                pc: cpu.pc,
                stop: kernel::Stop::Process(code),
            },
            error => BootFault::Native {
                detail: error.to_string(),
            },
        }
    })
}

struct Callbacks {
    workers: std::sync::Arc<crate::native_threads::Workers>,
    registry: std::sync::Arc<host_cb::HostRegistry>,
    checkpoint_batch: bool,
    last_checkpoint: std::time::Instant,
    checkpoint_completed: bool,
}

impl Callbacks {
    fn new() -> Self {
        static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        let checkpoint_batch = *ENABLED.get_or_init(|| {
            let enabled = std::env::var("ZELDA_EXPERIMENT_BATCH_CHECKPOINTS")
                .is_ok_and(|value| value == "1");
            if enabled {
                eprintln!("host: EXPERIMENT batch native and nonblocking host-call checkpoints to 250us; SVC, blocking host-call returns and spin boundaries remain immediate");
            }
            enabled
        });
        let (workers, registry) =
            active::with_boot(|boot| (boot.rest.workers.clone(), boot.registry.clone()));
        Self {
            workers,
            registry,
            checkpoint_batch,
            last_checkpoint: std::time::Instant::now(),
            checkpoint_completed: false,
        }
    }
}

impl Host for Callbacks {
    fn cpu_statistics(&mut self, counters: compiled_guest::CpuCounters) {
        statistics::record(counters);
    }

    fn integer_services(&self) -> Option<compiled_guest::IntegerServices> {
        extern "C" fn ticks() -> u64 {
            crate::ticks::now()
        }
        extern "C" fn hz() -> u32 {
            crate::ticks::HZ as u32
        }
        extern "C" fn pacga(data: u64, modifier: u64) -> u64 {
            compiled_guest::pacga(data, modifier)
        }
        // SAFETY: these exact providers use only integer arithmetic and the
        // host monotonic clock; none can enter guest code or the scheduler.
        Some(unsafe { compiled_guest::IntegerServices::new(ticks, hz, pacga) })
    }

    fn callback(&mut self, event: Event, cpu: &mut cpu::Cpu) -> Result<u64, CallbackError> {
        self.callback_inner(event, cpu, false)
    }

    fn host_call_after_checkpoint(
        &mut self,
        address: u64,
        cpu: &mut cpu::Cpu,
    ) -> Result<u64, CallbackError> {
        // Only the immediately preceding logical checkpoint can supply this
        // admission. A budget-only return retains the normal expiry predicate.
        let checkpointed = std::mem::take(&mut self.checkpoint_completed);
        self.callback_inner(Event::HostCall { address }, cpu, checkpointed)
    }
}

impl Callbacks {
    fn callback_inner(
        &mut self,
        event: Event,
        cpu: &mut cpu::Cpu,
        checkpointed: bool,
    ) -> Result<u64, CallbackError> {
        self.checkpoint_completed = false;
        let _cost = statistics::callback(event, std::ptr::from_ref(cpu) as usize);
        if matches!(event, Event::Checkpoint) && platform::frame_trace::active() {
            let thread = active::with_rest(|rest| rest.thread);
            platform::frame_trace::event(
                "guest_cpu_checkpoint",
                format_args!(
                    "guest={} register_pc={} register_lr={} cpu_ns={:?} registers_not_instruction_sample=true",
                    thread.raw(),
                    cpu.pc,
                    cpu.x[30],
                    platform::frame_trace::thread_cpu_ns()
                ),
            );
        }
        // These callbacks neither release a virtual core nor mutate scheduler
        // state. Bound cooperative handoff latency instead of taking the global
        // kernel/event locks and scanning threads on every indirect dispatch.
        if self.checkpoint_batch && self.last_checkpoint.elapsed().as_micros() < 250 {
            match event {
                Event::Checkpoint => {
                    return Ok(
                        250_000u64.saturating_sub(self.last_checkpoint.elapsed().as_nanos() as u64)
                    );
                }
                Event::Ticks => return Ok(crate::ticks::now()),
                Event::TickHz => return Ok(crate::ticks::HZ),
                Event::Pacga { data, modifier } => {
                    return Ok(compiled_guest::pacga(data, modifier));
                }
                _ => {}
            }
        }
        let workers = &self.workers;
        let result = (|| {
            if input::GameWindow::attached().close_requested() {
                return Err(BootFault::Stopped {
                    pc: cpu.pc,
                    stop: kernel::Stop::Process(0),
                });
            }
            active::with_rest(|rest| {
                if cpu.pc == rest.nnmain {
                    rest.nnmain_entered = true;
                }
            });
            // Host callbacks retain their own visibility/wait boundaries.
            // Recording and libc calls need not settle the whole scheduler
            // twice per call while the cooperative checkpoint is still fresh.
            // SVC entry checkpoints under the same kernel guard as its body;
            // a separate preflight defeats the bounded quiet-yield path.
            if !checkpointed
                && !matches!(event, Event::Svc { .. })
                && (!self.checkpoint_batch
                    || !matches!(event, Event::HostCall { .. })
                    || self.last_checkpoint.elapsed().as_micros() >= 250)
            {
                workers.checkpoint(cpu)?;
                self.last_checkpoint = std::time::Instant::now();
                self.checkpoint_completed = matches!(event, Event::Checkpoint);
            }
            match event {
                Event::HostCall { address } => {
                    cpu.pc = address;
                    let registry = &self.registry;
                    let blocking = registry
                        .blocking_at(host_cb::GuestAddr::new(address))
                        .unwrap_or(false);
                    let thread = active::with_rest(|rest| rest.thread);
                    let away = if blocking {
                        crate::quiet_yield::disarm();
                        active::with_kernel(|kernel| {
                            kernel
                                .core_away(thread)
                                .map_err(|detail| BootFault::Kernel {
                                    pc: address,
                                    detail,
                                })
                        })?
                    } else {
                        false
                    };
                    let called = registry.dispatch(cpu).map_err(BootFault::Host);
                    let resumed = if away {
                        active::with_kernel(|kernel| {
                            kernel
                                .core_back(thread)
                                .map_err(|detail| BootFault::Kernel {
                                    pc: address,
                                    detail,
                                })
                        })
                    } else {
                        Ok(())
                    };
                    called?;
                    resumed?;
                    if let Some(error) = active::with_rest(|rest| rest.error.clone()) {
                        return Err(error);
                    }
                    if !self.checkpoint_batch
                        || blocking
                        || self.last_checkpoint.elapsed().as_micros() >= 250
                    {
                        workers.checkpoint(cpu)?;
                        self.last_checkpoint = std::time::Instant::now();
                    }
                    Ok(cpu.x[0])
                }
                Event::Svc { imm, pc } => {
                    crate::svc::execute(cpu, pc, imm)?;
                    Ok(cpu.x[0])
                }
                Event::Spin { head } => {
                    let thread = active::with_rest(|rest| rest.thread);
                    active::with_kernel(|kernel| {
                        kernel
                            .spin_gate(thread, head)
                            .map_err(|detail| BootFault::Kernel { pc: cpu.pc, detail })
                    })?;
                    workers.checkpoint(cpu)?;
                    Ok(0)
                }
                Event::Ticks => Ok(crate::ticks::now()),
                Event::TickHz => Ok(crate::ticks::HZ),
                Event::Pacga { data, modifier } => Ok(compiled_guest::pacga(data, modifier)),
                Event::Checkpoint => Ok(if self.checkpoint_batch {
                    250_000u64.saturating_sub(self.last_checkpoint.elapsed().as_nanos() as u64)
                } else {
                    0
                }),
                Event::FiberReturned { address, next } => {
                    crate::native_fibers::returned(address, next)?;
                    Ok(0)
                }
            }
        })();
        let error = match result {
            Ok(value) => {
                return match crate::native_fibers::take_switch() {
                    Some(target) => Err(CallbackError::Switch(target)),
                    None => Ok(value),
                };
            }
            Err(error) => error,
        };
        crate::native_fibers::cancel_switch();
        if !matches!(error, BootFault::Stopped { .. }) {
            workers.remember_fault(cpu, format!("before C unwind: {event:?}"));
        }
        let stop = match error {
            BootFault::Stopped {
                stop: kernel::Stop::Thread,
                ..
            } => Some(0),
            BootFault::Stopped {
                stop: kernel::Stop::Process(code),
                ..
            } => Some(code),
            _ => None,
        };
        active::with_rest(|rest| {
            if rest.error.is_none() {
                rest.error = Some(error.clone());
            }
        });
        Err(match stop {
            Some(code) => CallbackError::Stop(code),
            None => CallbackError::Fault(error.to_string()),
        })
    }
}
