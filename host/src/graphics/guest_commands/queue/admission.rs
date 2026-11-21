//! A reserved logical end exists before expensive preparation leaves Device.
//! Later queue calls can observe it; issue stops there until all accepted
//! prefixes have been published and the submitting continuation closes it.
use super::*;
pub(super) use crate::graphics::native_backend::lock_preparation_device;
use crate::graphics::{guest_shaders, native_backend::SharedDevice};
use std::sync::atomic::{AtomicBool, Ordering};

pub(in crate::graphics::guest_commands) struct Reservation {
    pub end: Issue,
    ready: AtomicBool,
}

impl Reservation {
    pub(super) fn new() -> Arc<Self> {
        Arc::new(Self {
            end: Issue::pending(),
            ready: AtomicBool::new(false),
        })
    }

    pub(in crate::graphics::guest_commands) fn ready(&self) -> bool {
        self.ready.load(Ordering::Acquire)
    }
}

pub(super) struct Caches {
    pub render: super::super::render::Cache,
    pub shaders: guest_shaders::State,
}

/// Preparation owns the loan, not a mutex protecting the issue engine. Drop
/// closes an accepted prefix even when a later prepare/encode returns an error.
pub(super) struct Loan {
    owner: SharedDevice,
    reservation: Arc<Reservation>,
    wake: Arc<crate::native_threads::Wake>,
    caches: Option<Caches>,
}

impl Loan {
    pub(super) fn new(
        owner: SharedDevice,
        guest: &mut GuestDevice,
        reservation: Arc<Reservation>,
    ) -> Result<Self, BootFault> {
        let shaders = guest.shaders.take_preparation()?;
        guest.commands.render_demand = guest.commands.render.demand();
        let caches = Caches {
            render: std::mem::take(&mut guest.commands.render),
            shaders,
        };
        Ok(Self {
            owner,
            reservation,
            wake: guest.commands.wake.clone(),
            caches: Some(caches),
        })
    }

    pub(super) fn caches(&mut self) -> &mut Caches {
        self.caches.as_mut().expect("live preparation cache loan")
    }

    pub(super) fn restore(&mut self) -> Result<(), BootFault> {
        let Some(caches) = self.caches.take() else {
            return Ok(());
        };
        let restored = lock_preparation_device(&self.owner, "prepare_restore").map(|mut guest| {
            guest.commands.render = caches.render;
            guest.shaders.restore_preparation(caches.shaders);
        });
        self.reservation.ready.store(true, Ordering::Release);
        self.wake.notify();
        restored
    }
}

impl Drop for Loan {
    fn drop(&mut self) {
        if let Err(error) = self.restore() {
            eprintln!("nvn: preparation owner restoration failed: {error:?}");
        }
    }
}
