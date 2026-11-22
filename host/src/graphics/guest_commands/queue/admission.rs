//! A per-job demand guard keeps optional inventory behind live preparation.
//! Caches stay with the preparation actor; the guard closes its exact reserved
//! end on success, error or unwind, without returning through the issue owner.
use super::*;
use crate::graphics::guest_shaders;
pub(super) use crate::graphics::native_backend::lock_preparation_device;

pub(super) struct Caches {
    pub render: super::super::render::Cache,
    pub shaders: guest_shaders::State,
}

pub(super) struct Loan<'a> {
    reservation: Arc<Reservation>,
    caches: Option<&'a mut Caches>,
}

impl<'a> Loan<'a> {
    pub(super) fn new(
        caches: &'a mut Caches,
        reservation: Arc<Reservation>,
    ) -> Result<Self, BootFault> {
        caches.shaders.begin_preparation()?;
        Ok(Self {
            reservation,
            caches: Some(caches),
        })
    }

    pub(super) fn caches(&mut self) -> &mut Caches {
        self.caches
            .as_deref_mut()
            .expect("live preparation cache guard")
    }

    pub(super) fn finish(&mut self) -> Result<(), BootFault> {
        let Some(caches) = self.caches.take() else {
            return Ok(());
        };
        caches.shaders.end_preparation();
        self.reservation.close()
    }
}

impl Drop for Loan<'_> {
    fn drop(&mut self) {
        if let Err(error) = self.finish() {
            eprintln!("nvn: preparation reservation close failed: {error:?}");
        }
    }
}
