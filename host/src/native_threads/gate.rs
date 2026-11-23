use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use cpu::Cpu;
use kernel::{Phase, Registers, Stop, SvcHandled, SvcStep};

use super::{Wake, Workers};
use crate::active;
use crate::fault::BootFault;

impl Workers {
    /// Park the current C continuation in place until its SVC is complete.
    /// The caller must route the returned owner and copy registers back to Cpu.
    pub(crate) fn wait_gate(
        self: &Arc<Self>,
        cpu: &Cpu,
        regs: &mut Registers,
        imm: u32,
    ) -> Result<(SvcHandled, bool), BootFault> {
        self.resume_gate(cpu, regs, imm, None)
    }

    pub(super) fn resume_gate(
        self: &Arc<Self>,
        cpu: &Cpu,
        regs: &mut Registers,
        imm: u32,
        mut ticket: Option<kernel::NativeReturn>,
    ) -> Result<(SvcHandled, bool), BootFault> {
        let thread = active::with_rest(|rest| rest.thread);
        let _trace = platform::frame_trace::Interval::begin(
            "guest_gate",
            format_args!(
                "guest={} pc={} missing_reason=use_prior_svc_on_same_tid",
                thread.raw(),
                regs.pc
            ),
        );
        let wake = self.guest_wake(thread);
        let mut trace_wait_recorded = false;
        loop {
            let observed = wake.snapshot();
            self.check_stop(cpu.pc)?;
            if let Some((handled, result)) = ticket.as_ref().and_then(kernel::NativeReturn::consume)
            {
                *regs = result;
                let cpu_ns = platform::frame_trace::selected_guest_active(thread.raw())
                    .then(platform::frame_trace::thread_cpu_ns)
                    .flatten();
                platform::frame_trace::event(
                    "guest_gate_handoff",
                    format_args!("guest={} svc={imm} cpu_ns={cpu_ns:?}", thread.raw()),
                );
                return Ok((handled, true));
            }
            let (step, retained, deadline) = active::with_kernel(|kernel| {
                kernel
                    .advance_to(self.now())
                    .map_err(|detail| BootFault::Kernel {
                        pc: regs.pc,
                        detail,
                    })?;
                let step = kernel
                    .poll(thread, regs)
                    .map_err(|detail| BootFault::Kernel {
                        pc: regs.pc,
                        detail,
                    })?;
                let (step, retained) =
                    super::svc::retain_return(kernel, thread, imm, regs.pc, step)?;
                if !trace_wait_recorded && platform::frame_trace::active() {
                    if let Some(guest) = kernel.threads.get(thread) {
                        platform::frame_trace::event(
                            "guest_wait_state",
                            format_args!(
                                "guest={} phase={:?} wait={:?}",
                                thread.raw(),
                                guest.phase,
                                guest.wait
                            ),
                        );
                    }
                    trace_wait_recorded = true;
                }
                let deadline = if matches!(step, SvcStep::Parked) {
                    if !matches!(imm, 0x09 | 0x16 | 0x27) {
                        ticket = kernel.arm_native_return(thread);
                    }
                    kernel.next_wake_ns(thread)
                } else {
                    None
                };
                Ok((step, retained, deadline))
            })?;
            match step {
                SvcStep::Returned(handled) => {
                    let cpu_ns = platform::frame_trace::selected_guest_active(thread.raw())
                        .then(platform::frame_trace::thread_cpu_ns)
                        .flatten();
                    platform::frame_trace::guest_event(
                        "guest_gate_resume",
                        thread.raw(),
                        format_args!(
                            "svc={imm} pc={} lr={} x0={} cpu_ns={cpu_ns:?}",
                            regs.pc, regs.x[30], regs.x[0]
                        ),
                    );
                    return Ok((handled, retained));
                }
                SvcStep::Stopped(stop) => return Err(BootFault::Stopped { pc: regs.pc, stop }),
                SvcStep::Parked => self.wait_progress(&wake, observed, deadline, None),
            }
        }
    }

    /// Gate an unblocked continuation without consuming deferred SVC results.
    pub(crate) fn checkpoint(self: &Arc<Self>, cpu: &mut Cpu) -> Result<(), BootFault> {
        let thread = active::with_rest(|rest| rest.thread);
        let wake = self.guest_wake(thread);
        loop {
            let observed = wake.snapshot();
            self.check_stop(cpu.pc)?;
            let (running, deadline) = active::with_kernel(|kernel| {
                active::with_rest(|rest| {
                    if rest.dispatch_lease.is_none() {
                        rest.dispatch_lease = kernel.dispatch_lease(thread);
                    }
                });
                kernel
                    .advance_to(self.now())
                    .map_err(|detail| BootFault::Kernel { pc: cpu.pc, detail })?;
                if let Some(code) = kernel.process_exit_code() {
                    return Err(BootFault::Stopped {
                        pc: cpu.pc,
                        stop: Stop::Process(code),
                    });
                }
                let exited = kernel
                    .threads
                    .get(thread)
                    .is_none_or(|thread| thread.phase == Phase::Exited);
                if exited {
                    return Err(BootFault::Stopped {
                        pc: cpu.pc,
                        stop: Stop::Thread,
                    });
                }
                let running = kernel
                    .native_checkpoint(thread)
                    .map_err(|detail| BootFault::Kernel { pc: cpu.pc, detail })?;
                let deadline = if running {
                    None
                } else {
                    kernel.next_wake_ns(thread)
                };
                Ok((running, deadline))
            })?;
            if running {
                return Ok(());
            }
            self.wait_progress(&wake, observed, deadline, None);
        }
    }

    /// Honor preemption or core loss without advancing time or scanning threads.
    ///
    /// `call_svc` already drove the clock before a kernel body. A routed memory
    /// or IPC reply must [`Self::checkpoint`] so time spent in the service is
    /// applied. Parking falls through to that wait; a running owner returns here.
    pub(crate) fn retain_core(self: &Arc<Self>, cpu: &mut Cpu) -> Result<(), BootFault> {
        let thread = active::with_rest(|rest| rest.thread);
        self.check_stop(cpu.pc)?;
        let running = active::with_kernel(|kernel| {
            if let Some(code) = kernel.process_exit_code() {
                return Err(BootFault::Stopped {
                    pc: cpu.pc,
                    stop: Stop::Process(code),
                });
            }
            let exited = kernel
                .threads
                .get(thread)
                .is_none_or(|thread| thread.phase == Phase::Exited);
            if exited {
                return Err(BootFault::Stopped {
                    pc: cpu.pc,
                    stop: Stop::Thread,
                });
            }
            kernel
                .native_checkpoint(thread)
                .map_err(|detail| BootFault::Kernel { pc: cpu.pc, detail })
        })?;
        if running {
            return Ok(());
        }
        self.checkpoint(cpu)
    }

    pub(super) fn wait_progress(
        &self,
        wake: &Wake,
        observed: u64,
        guest_deadline: Option<u64>,
        host_deadline: Option<Instant>,
    ) {
        let _trace = platform::frame_trace::Interval::begin(
            "host_park",
            format_args!(
                "wake_generation={observed} guest_deadline={guest_deadline:?} host_deadline={host_deadline:?}"
            ),
        );
        let timeout = [
            guest_deadline.map(|end| Duration::from_nanos(end.saturating_sub(self.now()))),
            host_deadline.map(|end| end.saturating_duration_since(Instant::now())),
            self.run_limit_ms
                .map(|ms| Duration::from_millis(ms).saturating_sub(self.epoch.elapsed())),
        ]
        .into_iter()
        .flatten()
        .min();
        wake.wait(observed, timeout);
    }

    /// Nonallocating mirror of check_stop for the integer-only lease probe.
    /// A miss returns to the original callback, which reports its exact error.
    /// now is from this worker's epoch; this observation never drives time.
    pub(crate) fn integer_service_ready(&self, now: u64) -> bool {
        !input::GameWindow::attached().close_requested()
            && self.failure.get().is_none()
            && !self.stopping.load(Ordering::Acquire)
            && self.run_limit_ms.is_none_or(|ms| now / 1_000_000 < ms)
    }

    pub(crate) fn check_stop(&self, pc: u64) -> Result<(), BootFault> {
        if input::GameWindow::attached().close_requested() {
            return Err(BootFault::Stopped {
                pc,
                stop: Stop::Process(0),
            });
        }
        self.failure_result()?;
        if self.stopping.load(Ordering::Acquire) {
            return Err(BootFault::Stopped {
                pc,
                stop: Stop::Process(0),
            });
        }
        if let Some(limit_ms) = self.run_limit_ms {
            if self.epoch.elapsed().as_millis() >= u128::from(limit_ms) {
                return Err(BootFault::RunLimit { limit_ms });
            }
        }
        Ok(())
    }

    /// Reuse the integer service's pre/post observation for both clock domains.
    pub(crate) fn now_at(&self, at: Instant) -> u64 {
        at.saturating_duration_since(self.epoch)
            .as_nanos()
            .min(u64::MAX as u128) as u64
    }

    pub(crate) fn now(&self) -> u64 {
        self.now_at(Instant::now())
    }
}
