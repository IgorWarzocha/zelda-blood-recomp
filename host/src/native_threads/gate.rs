use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use cpu::Cpu;
use kernel::{Phase, Registers, Stop, SvcHandled, SvcStep};

use super::{Wake, Workers, fault};
use crate::active;
use crate::fault::BootFault;

impl Workers {
    /// Park the current C continuation in place until its SVC is complete.
    /// The caller must route the returned owner and copy registers back to Cpu.
    pub(crate) fn wait_gate(
        self: &Arc<Self>,
        cpu: &mut Cpu,
        regs: &mut Registers,
    ) -> Result<SvcHandled, BootFault> {
        let thread = active::with_rest(|rest| rest.thread);
        let wake = self.guest_wake(thread);
        loop {
            let observed = wake.snapshot();
            self.check_stop(cpu.pc)?;
            let (step, deadline) = active::with_kernel(|kernel| {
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
                let deadline = if matches!(step, SvcStep::Parked) {
                    kernel.next_wake_ns(thread)
                } else {
                    None
                };
                Ok((step, deadline))
            })?;
            match step {
                SvcStep::Returned(handled) => return Ok(handled),
                SvcStep::Stopped(stop) => return Err(BootFault::Stopped { pc: regs.pc, stop }),
                SvcStep::Parked => self.wait_progress(&wake, observed, deadline, None, None),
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
            self.wait_progress(&wake, observed, deadline, None, None);
        }
    }

    pub(super) fn wait_progress(
        &self,
        wake: &Wake,
        observed: u64,
        guest_deadline: Option<u64>,
        host_deadline: Option<Instant>,
        foreign_poll: Option<Duration>,
    ) {
        // Window close currently has no progress callback. Bound only that
        // foreign check, not ordinary scheduler handoffs, to fifty milliseconds.
        let mut timeout = Duration::from_millis(50);
        // Diagnostic trade-off: expose missed producer notifications by paying
        // for frequent predicate checks. Never treat a poll as completion.
        static FAST_POLL: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        if *FAST_POLL.get_or_init(|| {
            let enabled = std::env::var("ZELDA_EXPERIMENT_FAST_PARK_POLL")
                .is_ok_and(|value| value == "1");
            if enabled {
                eprintln!("host: EXPERIMENT 1ms parked-thread polling; higher CPU use, readiness predicates remain authoritative");
            }
            enabled
        }) {
            timeout = Duration::from_millis(1);
        }
        if let Some(deadline) = guest_deadline {
            timeout = timeout.min(Duration::from_nanos(deadline.saturating_sub(self.now())));
        }
        if let Some(deadline) = host_deadline {
            timeout = timeout.min(deadline.saturating_duration_since(Instant::now()));
        }
        if let Some(interval) = foreign_poll {
            timeout = timeout.min(interval);
        }
        if let Some(limit_ms) = self.run_limit_ms {
            timeout =
                timeout.min(Duration::from_millis(limit_ms).saturating_sub(self.epoch.elapsed()));
        }
        wake.wait(observed, Some(timeout));
    }

    pub(super) fn check_stop(&self, pc: u64) -> Result<(), BootFault> {
        if input::GameWindow::attached().close_requested() {
            return Err(BootFault::Stopped {
                pc,
                stop: Stop::Process(0),
            });
        }
        let failure = active::with_rest(|rest| rest.failure.clone());
        if let Some(error) = failure
            .lock()
            .map_err(|_| fault("guest failure lock poisoned"))?
            .clone()
        {
            return Err(error);
        }
        self.event_result()?;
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

    pub(super) fn now(&self) -> u64 {
        self.epoch.elapsed().as_nanos().min(u64::MAX as u128) as u64
    }
}
