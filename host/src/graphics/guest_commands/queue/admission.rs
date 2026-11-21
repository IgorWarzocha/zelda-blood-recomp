//! A reserved logical end exists before expensive preparation leaves Device.
//! Later queue calls can observe it; issue stops there until all accepted
//! prefixes have been published and the submitting continuation closes it.
use super::*;
pub(super) use crate::graphics::native_backend::lock_preparation_device;
use crate::graphics::{guest_shaders, native_backend::SharedDevice};
pub(super) struct Caches {
    pub render: super::super::render::Cache,
    pub shaders: guest_shaders::State,
}

/// Preparation owns the loan, not a mutex protecting the issue engine. Drop
/// closes an accepted prefix even when a later prepare/encode returns an error.
pub(super) struct Loan {
    owner: SharedDevice,
    reservation: Arc<Reservation>,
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
        let closed = self.reservation.close();
        restored.and(closed)
    }
}

impl Drop for Loan {
    fn drop(&mut self) {
        if let Err(error) = self.restore() {
            eprintln!("nvn: preparation owner restoration failed: {error:?}");
        }
    }
}
