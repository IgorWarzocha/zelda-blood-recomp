//! Keep each physical footprint beside its original allocation's registration.
use super::ordered::{PhysicalAccess, Positioned};
use crate::allocation::GuestOrigin;
use std::sync::Arc;

struct Access {
    value: PhysicalAccess,
    origin: Option<Arc<GuestOrigin>>,
}

/// All accesses remain available for retirement queries. Alias planning filters
/// current guest-pool membership directly from the retained original receipt.
#[derive(Default)]
pub struct PhysicalAccesses(Vec<Access>);

impl PhysicalAccesses {
    pub fn iter(&self) -> impl ExactSizeIterator<Item = &PhysicalAccess> {
        self.0.iter().map(|access| &access.value)
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn guest_physical(&self) -> impl Iterator<Item = PhysicalAccess> + '_ {
        self.0.iter().filter_map(|access| {
            let value = access.value;
            access
                .origin
                .as_ref()
                .filter(|origin| origin.contains(value.address, value.size))
                .map(|_| value)
        })
    }

    pub(super) fn push(&mut self, source: &Positioned) {
        self.0.push(Access {
            value: source.access,
            origin: source.origin.clone(),
        });
    }
}
