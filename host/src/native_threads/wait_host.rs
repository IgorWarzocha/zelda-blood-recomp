//! Host waits release their guest core while keeping the C continuation live.

use std::sync::Arc;
use std::time::Instant;

use platform::sync::Notifications;

use super::{Wake, Workers};
use crate::{active, fault::BootFault};

enum Progress<'a> {
    Native(&'a Arc<Wake>),
    External(&'a Notifications),
    Inline,
}

impl Workers {
    /// Keep synchronous completion on the owning OS stack without making
    /// a virtual core unavailable for the duration of native-only work.
    pub(crate) fn captured_host_work<T>(
        self: &Arc<Self>,
        cpu: &mut cpu::Cpu,
        work: impl FnOnce() -> Result<T, BootFault>,
    ) -> Result<T, BootFault> {
        let thread = active::with_rest(|rest| rest.thread);
        let failure = |detail| BootFault::Kernel { pc: cpu.pc, detail };
        let away = active::with_kernel(|kernel| kernel.host_work_away(thread).map_err(failure))?;
        platform::frame_trace::event(
            "guest_host_work_loan",
            format_args!("guest={} pc={} lent={away}", thread.raw(), cpu.pc),
        );
        if !away {
            return work();
        }
        crate::quiet_yield::disarm();
        let value = work();
        let retained = active::with_kernel(|kernel| {
            kernel.core_back(thread).map_err(failure)?;
            kernel.advance_to(self.now()).map_err(failure)?;
            if let Some(code) = kernel.process_exit_code() {
                return Err(BootFault::Stopped { pc: cpu.pc, stop: kernel::Stop::Process(code) });
            }
            kernel.native_checkpoint(thread).map_err(failure)
        })?;
        if !retained {
            self.checkpoint(cpu)?;
        }
        self.check_stop(cpu.pc)?;
        value
    }

    pub(crate) fn wait_host_external<T>(
        self: &Arc<Self>,
        cpu: &mut cpu::Cpu,
        source: &Notifications,
        deadline: Option<Instant>,
        poll: impl FnMut() -> Result<Option<T>, BootFault>,
    ) -> Result<T, BootFault> {
        self.wait_host_cpu(cpu, deadline, Progress::External(source), poll)
    }

    pub(crate) fn wait_ipc(&self, pc: u64, wait: &ipc::SyncWait) -> Result<(), BootFault> {
        // The routed SVC owns the final checkpoint after its response.
        self.wait_host_inner(pc, None, Progress::External(wait.progress()), || {
            wait.try_finish()
                .map_err(|detail| BootFault::Ipc { detail })
        })
        .map(|((), _)| ())
    }

    /// Producers publish before pulsing graphics progress. Deadline expiry only
    /// runs the predicate again; it never fabricates a successful host result.
    /// A finite-deadline predicate must return its real timeout result at expiry.
    pub(crate) fn wait_host_notified<T>(
        self: &Arc<Self>,
        cpu: &mut cpu::Cpu,
        deadline: Option<Instant>,
        poll: impl FnMut() -> Result<Option<T>, BootFault>,
    ) -> Result<T, BootFault> {
        self.wait_host_on(cpu, &self.graphics.guest, deadline, poll)
    }

    pub(crate) fn wait_host_on<T>(
        self: &Arc<Self>,
        cpu: &mut cpu::Cpu,
        source: &Arc<Wake>,
        deadline: Option<Instant>,
        poll: impl FnMut() -> Result<Option<T>, BootFault>,
    ) -> Result<T, BootFault> {
        self.wait_host_cpu(cpu, deadline, Progress::Native(source), poll)
    }

    pub(crate) fn wait_host_once<T>(
        self: &Arc<Self>,
        cpu: &mut cpu::Cpu,
        body: impl FnOnce() -> Result<T, BootFault>,
    ) -> Result<T, BootFault> {
        // The body owns its wait (e.g. a short blocking mutex acquisition).
        // It must never subscribe to unrelated producer notifications.
        let mut body = Some(body);
        self.wait_host_cpu(cpu, None, Progress::Inline, || {
            body.take().expect("host wait body executes once")().map(Some)
        })
    }

    fn wait_host_cpu<T>(
        self: &Arc<Self>,
        cpu: &mut cpu::Cpu,
        deadline: Option<Instant>,
        progress: Progress<'_>,
        poll: impl FnMut() -> Result<Option<T>, BootFault>,
    ) -> Result<T, BootFault> {
        let (message, away) = self.wait_host_inner(cpu.pc, deadline, progress, poll)?;
        if away {
            self.checkpoint(cpu)?;
        }
        // Nested host waits leave core restoration to the outer caller.
        Ok(message)
    }

    fn wait_host_inner<T>(
        &self,
        pc: u64,
        deadline: Option<Instant>,
        progress: Progress<'_>,
        mut poll: impl FnMut() -> Result<Option<T>, BootFault>,
    ) -> Result<(T, bool), BootFault> {
        crate::quiet_yield::disarm();
        let thread = active::with_rest(|rest| rest.thread);
        let wake = self.guest_wake(thread);
        // Register before the final readiness check; retain only this producer
        // until the predicate completes. Scheduler and stop use the same wake.
        let subscription = match progress {
            Progress::Native(source) => (Some(source.subscribe(&wake)), None),
            Progress::External(source) => {
                let wake = Arc::downgrade(&wake);
                (
                    None,
                    Some(source.subscribe(move || {
                        if let Some(wake) = wake.upgrade() {
                            wake.notify();
                        }
                    })),
                )
            }
            Progress::Inline => (None, None),
        };
        let away = active::with_kernel(|kernel| {
            kernel
                .core_away(thread)
                .map_err(|detail| BootFault::Kernel { pc, detail })
        })?;
        let result = (|| {
            // Successful StartThread admits its worker before returning from
            // svc::execute. A host wait cannot create an unadmitted child.
            loop {
                let observed = wake.snapshot();
                self.check_stop(pc)?;
                let guest_deadline = active::with_kernel(|kernel| {
                    kernel
                        .advance_to(self.now())
                        .map_err(|detail| BootFault::Kernel { pc, detail })?;
                    if let Some(code) = kernel.process_exit_code() {
                        return Err(BootFault::Stopped {
                            pc,
                            stop: kernel::Stop::Process(code),
                        });
                    }
                    Ok(kernel.next_wake_ns(thread))
                })?;
                if let Some(message) = poll()? {
                    return Ok(message);
                }
                self.wait_progress(&wake, observed, guest_deadline, deadline);
            }
        })();
        drop(subscription);
        let restored = if away {
            active::with_kernel(|kernel| {
                kernel
                    .core_back(thread)
                    .map_err(|detail| BootFault::Kernel { pc, detail })
            })
        } else {
            Ok(())
        };
        let message = result?;
        restored?;
        Ok((message, away))
    }
}
