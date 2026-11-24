//! Cancellation addresses the live child incarnation, not a recycled PID.
use platform::host::ChildInterrupt;
use std::{
    cell::RefCell,
    io,
    process::Child,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

#[derive(Default)]
pub struct OptimizerCancellation {
    stopped: AtomicBool,
    children: Mutex<Vec<Arc<ChildInterrupt>>>,
}

impl OptimizerCancellation {
    pub fn stopped(&self) -> bool {
        self.stopped.load(Ordering::Acquire)
    }

    pub fn stop(&self) {
        if self.stopped.swap(true, Ordering::AcqRel) {
            return;
        }
        super::slots::wake_waiters();
        for fd in self.children.lock().unwrap().iter() {
            // The lane owns wait/reap. This only interrupts its exact child.
            if let Err(error) = fd.kill() {
                eprintln!("native optimizer: cancel owned child: {error}");
            }
        }
    }
}

thread_local! {
    static CURRENT: RefCell<Option<Arc<OptimizerCancellation>>> = const { RefCell::new(None) };
}

pub(in super::super) fn scoped<T>(
    cancel: &Arc<OptimizerCancellation>,
    call: impl FnOnce() -> T,
) -> T {
    struct Restore(Option<Arc<OptimizerCancellation>>);
    impl Drop for Restore {
        fn drop(&mut self) {
            CURRENT.with(|current| current.replace(self.0.take()));
        }
    }
    let _restore = Restore(CURRENT.with(|current| current.replace(Some(cancel.clone()))));
    call()
}

pub(super) fn stopped() -> bool {
    CURRENT.with(|current| {
        current
            .borrow()
            .as_ref()
            .is_some_and(|owner| owner.stopped())
    })
}

pub(super) struct ChildRegistration(Arc<OptimizerCancellation>, Arc<ChildInterrupt>);

impl ChildRegistration {
    pub(super) fn new(child: &mut Child) -> io::Result<Option<Self>> {
        let Some(owner) = CURRENT.with(|current| current.borrow().clone()) else {
            return Ok(None);
        };
        let mut children = owner.children.lock().unwrap();
        if owner.stopped() {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "native compilation cancelled",
            ));
        }
        let Some(fd) = ChildInterrupt::register(child)? else {
            return Ok(None);
        };
        let fd = Arc::new(fd);
        children.push(fd.clone());
        drop(children);
        Ok(Some(Self(owner, fd)))
    }
}

impl Drop for ChildRegistration {
    fn drop(&mut self) {
        self.0
            .children
            .lock()
            .unwrap()
            .retain(|fd| !Arc::ptr_eq(fd, &self.1));
    }
}
