//! A descriptor names 32 backing bytes, not a pool wrapper and local index.
use super::{Error, Runtime};
use crate::record::{AttachedTexture, DescriptorPoolRef};

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(super) struct Key {
    /// Zero means an imported CPU address, shared by overlapping imports.
    pub storage: u64,
    pub offset: u64,
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) enum Value {
    Texture(AttachedTexture),
    Sampler([u8; 44]),
}

#[derive(Clone)]
pub(super) struct Registration {
    pub value: Value,
    _texture_lease: crate::texture_lifetime::Leases,
    epoch: u64,
    object: u64,
    pool: DescriptorPoolRef,
    index: u32,
}
impl Registration {
    pub(super) fn texture(&self) -> Option<AttachedTexture> {
        match self.value {
            Value::Texture(t) => Some(t),
            Value::Sampler(_) => None,
        }
    }
    pub(super) fn describe(&self) -> String {
        let kind = match self.value {
            Value::Texture(t) => format!("texture serial {}", t.serial.value()),
            Value::Sampler(_) => "sampler".into(),
        };
        format!(
            "{kind}, epoch {}, object {:#x}, pool {:#x}/{}, index {}",
            self.epoch,
            self.object,
            self.pool.addr.value(),
            self.pool.count,
            self.index
        )
    }
}

impl Runtime {
    /// Canonical slot coordinates match descriptor_key, including CPU aliases.
    /// Deleted slots retain a mutation stamp in the owning definition catalog.
    pub(super) fn descriptor_ranges_version(
        &self,
        spans: &[super::virtual_pool::Span],
    ) -> Result<u64, Error> {
        let ranges = spans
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
            .collect::<Result<Vec<_>, Error>>()?;
        Ok(self.descriptors.range_version(&ranges))
    }

    /// Build registered definitions from the caller's validated live mapping.
    /// Its canonical counter dependency must already cover these exact spans.
    pub(super) fn descriptor_directory_spans(
        &self,
        spans: &[super::virtual_pool::Span],
    ) -> Result<Vec<(u32, Value)>, Error> {
        let mut out = Vec::new();
        let mut logical = 0u64;
        let registrations = self.descriptors.iter().collect::<Vec<_>>();
        for span in spans {
            let (storage, start) = span
                .cpu_address
                .map_or((span.serial, span.offset), |address| (0, address));
            let end = start.checked_add(span.size).ok_or(Error::Argument)?;
            for (key, registration) in &registrations {
                if key.storage != storage || key.offset < start || key.offset >= end {
                    continue;
                }
                if key.offset.checked_add(32).is_none_or(|limit| limit > end) {
                    return Err(Error::Unsupported(
                        "native descriptor slot crosses physical mappings".into(),
                    ));
                }
                let byte = logical
                    .checked_add(key.offset - start)
                    .ok_or(Error::Argument)?;
                if byte % 32 != 0 {
                    return Err(Error::Argument);
                }
                out.push((
                    u32::try_from(byte / 32).map_err(|_| Error::Argument)?,
                    registration.value,
                ));
            }
            logical = logical.checked_add(span.size).ok_or(Error::Argument)?;
        }
        out.sort_by_key(|entry| entry.0);
        out.dedup_by_key(|entry| entry.0);
        Ok(out)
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
    pub(super) fn register_descriptor(
        &mut self,
        object: u64,
        pool: DescriptorPoolRef,
        index: u32,
        value: Value,
    ) -> Result<(), Error> {
        let key = self.descriptor_key(pool, index)?;
        let epoch = self
            .descriptor_epoch
            .try_update(
                std::sync::atomic::Ordering::AcqRel,
                std::sync::atomic::Ordering::Acquire,
                |epoch| epoch.checked_add(1),
            )
            .map_err(|_| Error::Argument)?
            + 1;
        let unchanged = self.descriptors.insert_with_equivalence(
            key,
            Registration {
                _texture_lease: self.texture_owners.lease(match value {
                    Value::Texture(t) => Some(t.serial.value()),
                    Value::Sampler(_) => None,
                }),
                value,
                epoch,
                object,
                pool,
                index,
            },
            |old, new| old.value == new.value,
        );
        // This is semantic definition reuse only. The new registration still
        // owns its exact lease/provenance; mappings and actual bytes stay live.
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
    pub(super) fn texture_descriptor(
        &self,
        pool: DescriptorPoolRef,
        index: u32,
    ) -> Result<Option<AttachedTexture>, Error> {
        let key = self.descriptor_key(pool, index)?;
        Ok(self
            .descriptors
            .get(&key)
            .and_then(|registration| registration.texture()))
    }
    pub(super) fn descriptor_missing(
        &self,
        kind: &str,
        pool: DescriptorPoolRef,
        index: u32,
    ) -> Error {
        let key = self.descriptor_key(pool, index);
        let slot_bytes = pool
            .addr
            .value()
            .checked_add(u64::from(index) * 32)
            .ok_or(Error::Argument)
            .and_then(|address| self.gpu_read(address, 32))
            .map(|bytes| {
                bytes
                    .iter()
                    .map(|byte| format!("{byte:02x}"))
                    .collect::<String>()
            });
        let mut nearby = Vec::new();
        let mut existing = None;
        if let Ok(key) = key {
            existing = self.descriptors.get(&key).map(|r| r.describe());
            let mut entries: Vec<_> = self
                .descriptors
                .iter()
                .filter(|(k, _)| k.storage == key.storage)
                .collect();
            entries.sort_unstable_by_key(|(k, _)| k.offset.abs_diff(key.offset));
            nearby = entries
                .into_iter()
                .take(3)
                .map(|(k, r)| format!("{k:?}: {}", r.describe()))
                .collect();
        }
        Error::Unsupported(format!(
            "unregistered {kind} descriptor {index}; pool={:#x}/{}, key={key:?}, slot_bytes={slot_bytes:?}, occupying={existing:?}, live_registration_epoch={}, registered_slots={}, nearest={nearby:?}",
            pool.addr.value(),
            pool.count,
            self.descriptor_epoch
                .load(std::sync::atomic::Ordering::Acquire),
            self.descriptors.len()
        ))
    }
}
