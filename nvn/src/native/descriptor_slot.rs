//! A descriptor names 32 backing bytes, not a pool wrapper and local index.
use super::{Error, Runtime};
use crate::native::DeviceSession;
use crate::record::{AttachedTexture, DescriptorPoolRef};

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub(super) struct Key {
    /// Zero means an imported CPU address, shared by overlapping imports.
    pub storage: u64,
    pub offset: u64,
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) struct ImageGeometry {
    pub storage: u64,
    pub size: u64,
    pub target: u32,
    pub format: u32,
    pub swizzle: [u8; 4],
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) enum Value {
    Texture(AttachedTexture, ImageGeometry),
    Sampler([u8; 44]),
}

#[derive(Clone)]
pub(super) struct Registration {
    pub value: Value,
    _texture_lease: crate::texture_lifetime::Leases,
}
impl Registration {
    pub(super) fn texture(&self) -> Option<AttachedTexture> {
        match self.value {
            Value::Texture(t, _) => Some(t),
            Value::Sampler(_) => None,
        }
    }
}

pub(super) fn ranges(spans: &[super::virtual_pool::Span]) -> Result<Vec<(u64, u64, u64)>, Error> {
    spans
        .iter()
        .map(|span| {
            let (domain, start) = span
                .cpu_address
                .map_or((span.serial, span.offset), |address| (0, address));
            let end = start.checked_add(span.size).ok_or(Error::Argument)?;
            if start % 32 != 0 || end % 32 != 0 {
                return Err(Error::Argument);
            }
            Ok((domain, start / 32, end / 32))
        })
        .collect()
}

impl DeviceSession {
    /// Canonical slot coordinates match descriptor_key, including CPU aliases.
    /// Deleted slots retain a mutation stamp in the owning definition catalog.
    pub(super) fn descriptor_ranges_version(
        &self,
        spans: &[super::virtual_pool::Span],
    ) -> Result<u64, Error> {
        Ok(self.shared.descriptors.range_version(&ranges(spans)?))
    }

    pub(super) fn descriptor_key(&self, pool: DescriptorPoolRef, index: u32) -> Result<Key, Error> {
        self.descriptor_slot(pool, index).map(|(key, _)| key)
    }

    pub(super) fn descriptor_slot(
        &self,
        pool: DescriptorPoolRef,
        index: u32,
    ) -> Result<(Key, super::virtual_pool::Span), Error> {
        if pool.addr.value() % 32 != 0 || index >= pool.count {
            return Err(Error::Argument);
        }
        let address = pool
            .addr
            .value()
            .checked_add(u64::from(index) * 32)
            .ok_or(Error::Argument)?;
        self.counter_address_dependency(address, 32)?;
        let spans = self.gpu_spans(address, 32)?;
        let [span] = spans.as_slice() else {
            return Err(Error::Unsupported(
                "descriptor bytes cross noncontiguous physical storage".into(),
            ));
        };
        let key = match span.cpu_address {
            Some(address) => Key {
                storage: 0,
                offset: address,
            },
            None => Key {
                storage: span.serial,
                offset: span.offset,
            },
        };
        Ok((key, *span))
    }
}
impl Runtime {
    pub(super) fn register_descriptor(
        &mut self,
        pool: DescriptorPoolRef,
        index: u32,
        value: Value,
    ) -> Result<(), Error> {
        let key = self.descriptor_key(pool, index)?;
        let unchanged = self.shared.descriptors.insert_with_equivalence(
            key,
            Registration {
                _texture_lease: self.shared.texture_owners.lease(match value {
                    Value::Texture(t, _) => Some(t.serial.value()),
                    Value::Sampler(_) => None,
                }),
                value,
            },
            |old, new| old.value == new.value,
        );
        // This is semantic definition reuse only. The new registration still
        // owns its exact semantic lease; mappings and actual bytes stay live.
        use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
        static REGISTRATIONS: AtomicU64 = AtomicU64::new(0);
        static REPEATS: AtomicU64 = AtomicU64::new(0);
        let repeats = REPEATS.fetch_add(u64::from(unchanged), Relaxed) + u64::from(unchanged);
        let registrations = REGISTRATIONS.fetch_add(1, Relaxed) + 1;
        if registrations.is_power_of_two() {
            eprintln!(
                "nvn: descriptor definition publications={registrations} equal_predecessors={repeats}; exact values compared under catalog lock, fresh registrations and deletion/change stamps retained"
            );
        }
        Ok(())
    }
}
impl DeviceSession {
    pub(super) fn texture_descriptor(
        &self,
        pool: DescriptorPoolRef,
        index: u32,
    ) -> Result<Option<AttachedTexture>, Error> {
        let key = self.descriptor_key(pool, index)?;
        Ok(self
            .shared
            .descriptors
            .get(&key)
            .and_then(|registration| registration.texture()))
    }
}
