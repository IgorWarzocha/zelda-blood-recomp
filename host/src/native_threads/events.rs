//! Nonblocking-kernel event delivery, including service teardown under the lock.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, TryLockError, Weak};

use kernel::{EventId, Handle, HandleObject, Kernel, ThreadId};

use super::{Workers, fault};
use crate::fault::BootFault;

#[derive(Clone)]
pub(crate) struct EventNotifier(Weak<Workers>);

pub(super) enum EventWork {
    Signal(EventId),
    Close(Handle),
}

impl EventNotifier {
    pub(crate) fn signal(&self, event: EventId) {
        if let Some(workers) = self.0.upgrade() {
            workers.post_event(EventWork::Signal(event));
        }
    }

    /// Transfer an unexposed, service-owned event handle to the scheduler for
    /// closing. The service must first join its producer and never reuse this
    /// handle; guest-visible event handles must be separately duplicated.
    pub(crate) fn close(&self, handle: Handle) {
        if let Some(workers) = self.0.upgrade() {
            workers.post_event(EventWork::Close(handle));
        }
    }
}

impl Workers {
    /// Recheck after all notifier producers have joined, not just guest workers.
    pub(crate) fn event_result(&self) -> Result<(), BootFault> {
        match self
            .event_failure
            .lock()
            .map_err(|_| fault("guest event failure lock poisoned"))?
            .clone()
        {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }

    pub(crate) fn notifier(self: &Arc<Self>) -> EventNotifier {
        EventNotifier(Arc::downgrade(self))
    }

    /// The only normal blocking kernel acquisition. A producer takes events
    /// then TRY-kernel; an owner takes kernel then events. The owner releases
    /// kernel while still holding events, so a producer cannot enqueue after
    /// the final drain but before unlock and lose its delivery handoff.
    /// No guest/service callback runs with the event queue locked.
    pub(crate) fn with_kernel<R>(
        &self,
        shared: &Arc<Mutex<Kernel>>,
        caller: ThreadId,
        body: impl FnOnce(&mut Kernel) -> Result<R, BootFault>,
    ) -> Result<R, BootFault> {
        let bound = self.kernel.get_or_init(|| shared.clone());
        if !Arc::ptr_eq(bound, shared) {
            return Err(fault("native workers received a different process kernel"));
        }
        let (mut kernel, kernel_poisoned) = match shared.lock() {
            Ok(kernel) => (kernel, false),
            Err(error) => (error.into_inner(), true),
        };
        let result = if kernel_poisoned {
            Err(fault("guest kernel lock poisoned"))
        } else {
            body(&mut kernel)
        };
        // This OS continuation is executing the body, not asleep on its Wake.
        // Its own scheduler result is already observed by that protocol. Keep
        // later event-drain wakes: those producers run AFTER the observation.
        let mut wakes = if kernel_poisoned {
            Vec::new()
        } else {
            let mut wakes = kernel.take_native_wakes();
            wakes.retain(|id| *id != caller);
            wakes
        };
        let (mut pending, poisoned) = match self.events.lock() {
            Ok(pending) => (pending, false),
            Err(error) => (error.into_inner(), true),
        };
        let delivered = if kernel_poisoned {
            Err(fault("guest kernel lock poisoned"))
        } else if poisoned {
            Err(fault("guest event queue poisoned"))
        } else {
            drain(&mut pending, &mut kernel)
        };
        let exited = if kernel_poisoned {
            false
        } else {
            for id in kernel.take_native_wakes() {
                if !wakes.contains(&id) {
                    wakes.push(id);
                }
            }
            kernel.process_exit_code().is_some()
        };
        kernel.publish_dispatch_horizon(result.is_ok() && delivered.is_ok(), crate::native::GRANT_NS);
        if result.is_ok() && delivered.is_ok() {
            kernel.publish_native_returns(&wakes);
        }
        drop(kernel);
        drop(pending);
        self.notify_guests(wakes, exited);
        if let Err(error) = &delivered {
            self.retain_event_failure(error.clone());
        }
        let value = result?;
        delivered?;
        Ok(value)
    }

    fn post_event(&self, event: EventWork) {
        if let Err(error) = self.try_post_event(event) {
            self.retain_event_failure(error);
        }
    }

    fn try_post_event(&self, event: EventWork) -> Result<(), BootFault> {
        let mut pending = self
            .events
            .lock()
            .map_err(|_| fault("guest event queue poisoned"))?;
        pending.push_back(event);
        let Some(shared) = self.kernel.get() else {
            // No services can start before the first native kernel operation.
            // Its exit drain also covers an early teardown notification.
            return Ok(());
        };
        let mut kernel = match shared.try_lock() {
            Ok(kernel) => kernel,
            Err(TryLockError::WouldBlock) => return Ok(()),
            Err(TryLockError::Poisoned(error)) => {
                // Even the fatal path preserves the queue/unlock ordering.
                drop(error.into_inner());
                drop(pending);
                return Err(fault("guest kernel lock poisoned"));
            }
        };
        // No blocking kernel acquisition: closing an IPC service may hold that
        // lock while joining this producer. Event application invokes no guest
        // or service callbacks, only kernel event/handle operations.
        let result = drain(&mut pending, &mut kernel);
        let wakes = kernel.take_native_wakes();
        let exited = kernel.process_exit_code().is_some();
        kernel.publish_dispatch_horizon(result.is_ok(), crate::native::GRANT_NS);
        if result.is_ok() {
            kernel.publish_native_returns(&wakes);
        }
        drop(kernel);
        drop(pending);
        self.notify_guests(wakes, exited);
        result
    }

    fn retain_event_failure(&self, error: BootFault) {
        let mut failure = self.event_failure.lock().unwrap_or_else(|e| e.into_inner());
        if failure.is_none() {
            *failure = Some(error);
        }
        drop(failure);
        self.shutdown();
    }
}

fn drain(pending: &mut VecDeque<EventWork>, kernel: &mut Kernel) -> Result<(), BootFault> {
    while let Some(event) = pending.pop_front() {
        match event {
            EventWork::Signal(id) => kernel
                .signal_event(id)
                .map_err(|detail| BootFault::Kernel { pc: 0, detail })?,
            EventWork::Close(handle) => {
                let object = kernel
                    .handles
                    .get(handle)
                    .map_err(|detail| BootFault::Kernel { pc: 0, detail })?;
                if !matches!(object, Some(HandleObject::Event { .. })) {
                    return Err(fault("queued event owner handle is no longer an event"));
                }
                let code = kernel.close_handle(handle);
                if code != 0 {
                    return Err(fault(format!(
                        "could not close event owner handle: {code:#x}"
                    )));
                }
            }
        }
    }
    Ok(())
}
