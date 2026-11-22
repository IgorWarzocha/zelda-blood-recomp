//! Original physical-pool membership, independent of mapping and byte authority.
use super::{Error, Pool};
use std::sync::{
    Arc,
    atomic::{AtomicU8, Ordering},
};

const UNCLAIMED: u8 = 0;
const RESERVED: u8 = 1;
const PUBLISHED: u8 = 2;
const RETIRED: u8 = 3;

pub(crate) struct GuestOrigin {
    address: u64,
    bytes: u64,
    state: AtomicU8,
}

impl GuestOrigin {
    pub(super) fn new(address: u64, bytes: u64) -> Self {
        Self {
            address,
            bytes,
            state: AtomicU8::new(UNCLAIMED),
        }
    }

    pub(crate) fn contains(&self, address: u64, bytes: u64) -> bool {
        self.state.load(Ordering::Acquire) == PUBLISHED
            && address
                .checked_sub(self.address)
                .is_some_and(|offset| offset <= self.bytes && bytes <= self.bytes - offset)
    }
}

/// The SDK pool book publishes and retires this one original registration.
/// Retained native footprints keep only its receipt, never this publishing owner.
pub struct GuestRegistration(Arc<GuestOrigin>);

impl GuestRegistration {
    pub fn publish(&self) {
        assert!(
            self.0
                .state
                .compare_exchange(RESERVED, PUBLISHED, Ordering::Release, Ordering::Relaxed,)
                .is_ok(),
            "guest physical registration published outside its owning transition",
        );
    }

    pub fn retire(&self) {
        self.0.state.store(RETIRED, Ordering::Release);
    }
}

impl Drop for GuestRegistration {
    fn drop(&mut self) {
        self.retire();
    }
}

impl Pool {
    /// Reserve before SDK publication. The original allocation can belong to
    /// only one registration incarnation; a failed initialization retires it.
    pub fn guest_registration(&self) -> Result<GuestRegistration, Error> {
        let origin = self
            .0
            .guest_origin
            .get()
            .ok_or(Error::Invalid("guest registration requires a native pool"))?;
        origin
            .state
            .compare_exchange(UNCLAIMED, RESERVED, Ordering::AcqRel, Ordering::Acquire)
            .map_err(|_| Error::Invalid("native pool already has a guest registration"))?;
        Ok(GuestRegistration(origin.clone()))
    }
}
