//! Host callbacks return to C before the compiled island unwinds guest frames.
//!
//! One scheduler drive covers indirect checkpoints and non-blocking host calls
//! for the island's maximum grant. Blocking returns, spin handoff, and routed
//! SVC replies still drive on their own dependencies.

use std::time::Instant;

use compiled_guest::{CallbackError, Event, Host, RunError};

use crate::{active, fault::BootFault};
mod lease;
mod recorder;

/// `compiled-guest` rejects a larger checkpoint grant than this.
pub(crate) const GRANT_NS: u64 = 250_000;
const HOST_CLOCK_STRIDE: u8 = 16;
const HOST_CLOCK_MARGIN_NS: u64 = 24_000;

pub(crate) fn call(cpu: &mut cpu::Cpu, entry: u64, args: &[u64]) -> Result<u64, BootFault> {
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
            RunError::Stopped(code) => {
                // Callback stop/error codes were returned from rest.error above.
                // shutdown's sole request_stop(0) becomes the native flag 1.
                let code = if code == 1
                    && active::with_rest(|rest| rest.workers.native_stop_requested())
                {
                    0
                } else {
                    code
                };
                BootFault::Stopped {
                    pc: cpu.pc,
                    stop: kernel::Stop::Process(code),
                }
            }
            error => BootFault::Native {
                detail: error.to_string(),
            },
        }
    })
}

struct Callbacks {
    workers: std::sync::Arc<crate::native_threads::Workers>,
    registry: std::sync::Arc<host_cb::HostRegistry>,
    // Grant remaining at last_now. Only a clock sample consumes time;
    // reading a cached sample must never move the horizon.
    last_now: Instant,
    remaining_ns: u64,
    clock_stride: u8,
    recorder: crate::graphics::native_backend::recorder_service::Service,
    nnmain: u64,
    nnmain_entered: bool,
}

impl Callbacks {
    fn new() -> Self {
        let (workers, registry, owners, nnmain, nnmain_entered) = active::with_boot(|boot| {
            (
                boot.rest.workers.clone(),
                boot.registry.clone(),
                boot.rest.native_graphics.clone(),
                boot.rest.nnmain,
                boot.rest.nnmain_entered,
            )
        });
        let recorder =
            crate::graphics::native_backend::recorder_service::Service::new(owners, &registry);
        let now = Instant::now();
        Self {
            workers,
            registry,
            last_now: now,
            remaining_ns: 0,
            clock_stride: 0,
            recorder,
            nnmain,
            nnmain_entered,
        }
    }

    #[inline]
    fn cached_now(&mut self) -> Instant {
        if self.clock_stride != 0 {
            self.clock_stride -= 1;
        } else {
            let now = Instant::now();
            let elapsed = now.saturating_duration_since(self.last_now).as_nanos();
            let left = u128::from(self.remaining_ns).saturating_sub(elapsed) as u64;
            self.sample_grant(now, left);
        }
        self.last_now
    }

    #[inline]
    fn sample_grant(&mut self, at: Instant, ns: u64) {
        self.last_now = at;
        self.clock_stride = HOST_CLOCK_STRIDE - 1;
        self.set_remaining(ns);
    }

    #[inline]
    fn set_remaining(&mut self, ns: u64) {
        self.remaining_ns = ns;
        if ns <= HOST_CLOCK_MARGIN_NS {
            self.clock_stride = 0;
        }
    }

    #[inline]
    fn grant_remaining(&mut self) -> Option<u64> {
        self.cached_now();
        (self.remaining_ns != 0).then_some(self.remaining_ns)
    }

    fn cover(&mut self) {
        self.sample_grant(Instant::now(), GRANT_NS);
    }

    /// Drive deadlines and yield, then cover non-blocking calls.
    fn drive(&mut self, cpu: &mut cpu::Cpu) -> Result<(), BootFault> {
        self.workers.checkpoint(cpu)?;
        self.cover();
        Ok(())
    }

    #[inline]
    fn current_grant(&mut self, pc: u64) -> Result<Option<u64>, BootFault> {
        if let Some(ns) = self.grant_remaining() {
            return Ok(Some(ns));
        }
        self.acquire_grant(pc)
    }

    #[inline(never)]
    fn acquire_grant(&mut self, pc: u64) -> Result<Option<u64>, BootFault> {
        let start = Instant::now();
        let remaining = active::with_rest(|r| {
            r.dispatch_lease
                .as_ref()
                .map_or(0, |lease| lease.remaining(self.workers.now_at(start)))
        })
        .min(GRANT_NS);
        if remaining == 0 {
            self.clock_stride = 0;
            return Ok(None);
        }
        self.workers.check_stop(pc)?;
        self.sample_grant(start, remaining);
        if platform::frame_trace::event_enabled("guest_core_lease") {
            platform::frame_trace::event(
                "guest_core_lease",
                format_args!("peer_grant_ns={remaining}"),
            );
        }
        Ok(Some(remaining))
    }

    #[inline]
    fn drive_if_due(&mut self, cpu: &mut cpu::Cpu) -> Result<(), BootFault> {
        if self.current_grant(cpu.pc)?.is_none() {
            self.drive(cpu)?;
        }
        Ok(())
    }
}

impl Host for Callbacks {
    fn try_zero_pair(&mut self, _address: u64) -> Result<bool, CallbackError> {
        Ok(false)
    }

    fn lease_service(&self) -> Option<compiled_guest::LeaseService> {
        Some(lease::service())
    }

    fn recorder_service(&self) -> Option<compiled_guest::RecorderService> {
        self.recorder.slots().map(recorder::service)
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

    #[inline]
    fn callback(&mut self, event: Event, cpu: &mut cpu::Cpu) -> Result<u64, CallbackError> {
        self.callback_with_slot(event, cpu, None)
    }

    #[inline]
    unsafe fn host_call_resolved(
        &mut self,
        address: u64,
        cpu: &mut cpu::Cpu,
        token: u64,
    ) -> Result<u64, CallbackError> {
        // The resolved ABI lends this registration from the live sealed table.
        let slot = unsafe {
            &*std::ptr::with_exposed_provenance::<host_cb::RegisteredCall>(token as usize)
        };
        self.callback_with_slot(Event::HostCall { address }, cpu, Some(slot))
    }
}

impl Callbacks {
    // Specialise the resolved call at its ABI entry instead of carrying
    // a general Event through the SDK fast path.
    #[inline(always)]
    fn callback_with_slot(
        &mut self,
        event: Event,
        cpu: &mut cpu::Cpu,
        slot: Option<&host_cb::RegisteredCall>,
    ) -> Result<u64, CallbackError> {
        let result = if input::GameWindow::attached().close_requested() {
            Err(BootFault::Stopped {
                pc: cpu.pc,
                stop: kernel::Stop::Process(0),
            })
        } else {
            if !self.nnmain_entered && cpu.pc == self.nnmain {
                self.nnmain_entered = true;
                active::with_rest(|rest| rest.nnmain_entered = true);
            }
            if let (Event::HostCall { address }, Some(slot)) = (event, slot) {
                self.host_call(cpu, address, Some(slot))
            } else {
                self.service(event, cpu)
            }
        };
        match result {
            Ok(value) => match crate::native_fibers::take_switch() {
                Some(target) => Err(CallbackError::Switch(target)),
                None => Ok(value),
            },
            Err(error) => self.failed(cpu, event, error),
        }
    }

    #[inline(never)]
    fn service(&mut self, event: Event, cpu: &mut cpu::Cpu) -> Result<u64, BootFault> {
        // The island anchors this remainder at its pre-callback timestamp.
        // Returning it skips another drive while that budget is still live.
        if let Event::Checkpoint = event {
            if let Some(remaining) = self.current_grant(cpu.pc)? {
                return Ok(remaining);
            }
        }
        match event {
            Event::HostCall { address } => self.host_call(cpu, address, None),
            Event::Svc { imm, pc } => {
                if matches!(imm, 0x0b | 0x10) {
                    let start = Instant::now();
                    let service = active::with_rest(|r| {
                        r.dispatch_lease
                            .as_ref()?
                            .service(imm, cpu.x[0], self.workers.now())
                    });
                    if let Some((value, remaining)) = service {
                        self.workers.check_stop(pc)?;
                        cpu.x[0] = value;
                        self.last_now = start;
                        self.set_remaining(remaining.min(GRANT_NS));
                        if platform::frame_trace::event_enabled("guest_core_service") {
                            platform::frame_trace::event(
                                "guest_core_service",
                                format_args!("svc={imm}"),
                            );
                        }
                        return Ok(value);
                    }
                }
                crate::svc::execute(cpu, pc, imm)?;
                // execute already retained the core, or drove after a routed
                // service. Non-blocking calls may share that result.
                self.cover();
                Ok(cpu.x[0])
            }
            Event::Spin { head } => self.spin(cpu, head),
            Event::Ticks => {
                self.drive_if_due(cpu)?;
                Ok(crate::ticks::now())
            }
            Event::TickHz => {
                self.drive_if_due(cpu)?;
                Ok(crate::ticks::HZ)
            }
            Event::Pacga { data, modifier } => {
                self.drive_if_due(cpu)?;
                Ok(compiled_guest::pacga(data, modifier))
            }
            Event::Checkpoint => {
                if platform::frame_trace::event_enabled("guest_cpu_checkpoint") {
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
                self.drive(cpu)?;
                Ok(GRANT_NS)
            }
            Event::RecorderCompleted => {
                // The setter committed once on the negotiated path. Its
                // expired post-call proof requires a drive, never replay.
                self.drive(cpu)?;
                Ok(GRANT_NS)
            }
            Event::FiberReturned { address, next } => {
                self.drive_if_due(cpu)?;
                crate::native_fibers::returned(address, next)?;
                Ok(0)
            }
        }
    }

    #[cold]
    fn failed(
        &self,
        cpu: &mut cpu::Cpu,
        event: Event,
        error: BootFault,
    ) -> Result<u64, CallbackError> {
        crate::native_fibers::cancel_switch();
        if !matches!(error, BootFault::Stopped { .. }) {
            self.workers
                .remember_fault(cpu, format!("before C unwind: {event:?}"));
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

impl Callbacks {
    #[inline(always)]
    fn host_call(
        &mut self,
        cpu: &mut cpu::Cpu,
        address: u64,
        slot: Option<&host_cb::RegisteredCall>,
    ) -> Result<u64, BootFault> {
        cpu.pc = address;
        let blocking = slot.map_or_else(
            || {
                self.registry
                    .blocking_at(host_cb::GuestAddr::new(address))
                    .unwrap_or(false)
            },
            host_cb::RegisteredCall::is_blocking,
        );
        // Blocking calls release the core themselves. A live grant already
        // yielded, so a non-blocking call does not settle on both sides.
        if !blocking {
            self.drive_if_due(cpu)?;
        }
        let away_thread = if blocking {
            let thread = active::with_rest(|rest| rest.thread);
            let away = active::with_kernel(|kernel| {
                kernel
                    .core_away(thread)
                    .map_err(|detail| BootFault::Kernel {
                        pc: address,
                        detail,
                    })
            })?;
            away.then_some(thread)
        } else {
            None
        };
        let recorder_address = cpu.x[0];
        let called = if let Some(slot) = slot {
            slot.invoke(cpu);
            Ok(())
        } else if let Some(name) = crate::graphics::unimplemented_proc_name(address) {
            eprintln!(
                "nvn.unimplemented: proc={name} lr={:#x} x0..x7={:#x?}",
                cpu.x[30],
                &cpu.x[..8]
            );
            Err(BootFault::Graphics {
                detail: format!(
                    "unimplemented NVN procedure {name}, lr={:#x}, x0..x7={:#x?}",
                    cpu.x[30],
                    &cpu.x[..8]
                ),
            })
        } else {
            self.registry.dispatch(cpu).map_err(BootFault::Host)
        };
        if slot.is_none_or(|slot| slot.name().as_bytes().starts_with(b"nvnCommandBuffer")) {
            self.recorder.refresh(recorder_address);
        }
        let resumed = if let Some(thread) = away_thread {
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
        // core_back can return without the core. A non-blocking call that
        // stayed comfortably inside the grant does not settle again.
        if blocking
            || (self.remaining_ns <= HOST_CLOCK_MARGIN_NS && self.grant_remaining().is_none())
        {
            self.drive(cpu)?;
        }
        Ok(cpu.x[0])
    }

    fn spin(&mut self, cpu: &mut cpu::Cpu, head: u64) -> Result<u64, BootFault> {
        // spin_gate's handoff clock is the kernel time a drive publishes.
        // A second scan is only required when that handoff drops the core.
        self.drive(cpu)?;
        let thread = active::with_rest(|rest| rest.thread);
        active::with_kernel(|kernel| {
            kernel
                .spin_gate(thread, head)
                .map_err(|detail| BootFault::Kernel { pc: cpu.pc, detail })
        })?;
        self.workers.retain_core(cpu)?;
        Ok(0)
    }
}
