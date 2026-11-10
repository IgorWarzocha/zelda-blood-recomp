//! Host waits release their guest core while keeping the C continuation live.

use std::sync::Arc;
use std::time::{Duration, Instant};

use super::Workers;
use crate::{active, fault::BootFault};

impl Workers {
    pub(crate) fn wait_notification(
        self: &Arc<Self>,
        cpu: &mut cpu::Cpu,
        queue: &ipc::system::Notify,
    ) -> Result<u32, BootFault> {
        self.wait_host(cpu, || Ok(queue.try_pop()))
    }

    pub(crate) fn wait_host<T>(
        self: &Arc<Self>,
        cpu: &mut cpu::Cpu,
        poll: impl FnMut() -> Result<Option<T>, BootFault>,
    ) -> Result<T, BootFault> {
        // Opaque host queues and raw guest-memory producers have no shared
        // progress contract. Retain their bounded fallback explicitly here.
        self.wait_host_inner(cpu, None, Some(Duration::from_millis(1)), poll)
    }

    /// Producers publish before pulsing Workers::wake(). Deadline expiry only
    /// runs the predicate again; it never fabricates a successful host result.
    /// A finite-deadline predicate must return its real timeout result at expiry.
    pub(crate) fn wait_host_notified<T>(
        self: &Arc<Self>,
        cpu: &mut cpu::Cpu,
        deadline: Option<Instant>,
        poll: impl FnMut() -> Result<Option<T>, BootFault>,
    ) -> Result<T, BootFault> {
        self.wait_host_inner(cpu, deadline, None, poll)
    }

    fn wait_host_inner<T>(
        self: &Arc<Self>,
        cpu: &mut cpu::Cpu,
        deadline: Option<Instant>,
        foreign_poll: Option<Duration>,
        mut poll: impl FnMut() -> Result<Option<T>, BootFault>,
    ) -> Result<T, BootFault> {
        let thread = active::with_rest(|rest| rest.thread);
        let wake = self.guest_wake(thread);
        // Subscribe before observing readiness. Only host-away notified waits
        // receive graphics progress; kernel-parked guests have separate wakes.
        let subscription = foreign_poll.is_none().then(|| self.wake.subscribe(&wake));
        let away = active::with_kernel(|kernel| {
            kernel
                .core_away(thread)
                .map_err(|detail| BootFault::Kernel { pc: cpu.pc, detail })
        })?;
        let result = (|| {
            // Admit children once before parking behind them. This continuation
            // cannot start guest threads while host-away; other continuations
            // admit their own children in svc::execute. Graphics progress must
            // not rescan every guest and take the worker-table lock per wake.
            self.check_stop(cpu.pc)?;
            self.start_runnable()?;
            loop {
                let observed = wake.snapshot();
                self.check_stop(cpu.pc)?;
                let guest_deadline = active::with_kernel(|kernel| {
                    kernel
                        .advance_to(self.now())
                        .map_err(|detail| BootFault::Kernel { pc: cpu.pc, detail })?;
                    if let Some(code) = kernel.process_exit_code() {
                        return Err(BootFault::Stopped {
                            pc: cpu.pc,
                            stop: kernel::Stop::Process(code),
                        });
                    }
                    Ok(kernel.next_wake_ns(thread))
                })?;
                if let Some(message) = poll()? {
                    return Ok(message);
                }
                self.wait_progress(&wake, observed, guest_deadline, deadline, foreign_poll);
            }
        })();
        drop(subscription);
        let restored = if away {
            active::with_kernel(|kernel| {
                kernel
                    .core_back(thread)
                    .map_err(|detail| BootFault::Kernel { pc: cpu.pc, detail })
            })
        } else {
            Ok(())
        };
        let message = result?;
        restored?;
        if away {
            self.checkpoint(cpu)?;
        }
        // A nested wait inside an already-away host call must stay away. Its
        // outer owner restores the core before returning to guest execution.
        Ok(message)
    }
}
