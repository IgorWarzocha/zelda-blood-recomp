//! Original physical-pool membership, independent of mapping and byte authority.
use super::{Error, Pool};
use std::sync::{
    Arc, OnceLock,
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
    cpu: OnceLock<(u64, Option<u64>)>,
}

impl GuestOrigin {
    pub(super) fn new(address: u64, bytes: u64) -> Self {
        Self {
            address,
            bytes,
            state: AtomicU8::new(UNCLAIMED),
            cpu: OnceLock::new(),
        }
    }

    /// Immutable SDK projection, independent of current bytes and registration.
    pub(crate) fn cpu_alias(&self, address: u64, bytes: u64) -> Option<(u64, u64)> {
        let offset = address.checked_sub(self.address)?;
        if offset > self.bytes || bytes > self.bytes - offset {
            return None;
        }
        let &(pool, base) = self.cpu.get()?;
        Some((pool, base?.checked_add(offset)?))
    }

    pub(crate) fn contains(&self, address: u64, bytes: u64) -> bool {
        self.state.load(Ordering::Acquire) == PUBLISHED
            && address
                .checked_sub(self.address)
                .is_some_and(|offset| offset <= self.bytes && bytes <= self.bytes - offset)
    }

    pub(crate) fn pool_serial(&self) -> Option<u64> {
        self.cpu.get().map(|(pool, _)| *pool)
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
    pub fn guest_registration(
        &self,
        pool: u64,
        cpu: Option<u64>,
    ) -> Result<GuestRegistration, Error> {
        let origin = self
            .0
            .guest_origin
            .get()
            .ok_or(Error::Invalid("guest registration requires a native pool"))?;
        origin
            .state
            .compare_exchange(UNCLAIMED, RESERVED, Ordering::AcqRel, Ordering::Acquire)
            .map_err(|_| Error::Invalid("native pool already has a guest registration"))?;
        origin
            .cpu
            .set((pool, cpu))
            .map_err(|_| Error::Invalid("native pool projection already registered"))?;
        Ok(GuestRegistration(origin.clone()))
    }
}
