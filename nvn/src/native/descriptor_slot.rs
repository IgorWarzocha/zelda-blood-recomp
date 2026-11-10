//! A descriptor names 32 backing bytes, not a pool wrapper and local index.
use super::{Error, Runtime};
use crate::record::{AttachedTexture, DescriptorPoolRef};

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(super) struct Key {
    /// Zero means an imported CPU address, shared by overlapping imports.
    pub storage: u64,
    pub offset: u64,
}

#[derive(Clone, Copy)]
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
    pub(super) fn descriptor_key(&self, pool: DescriptorPoolRef, index: u32) -> Result<Key, Error> {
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
        Ok(match span.cpu_address {
            Some(address) => Key {
                storage: 0,
                offset: address,
            },
            None => Key {
                storage: span.serial,
                offset: span.offset,
            },
        })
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
        self.descriptors.insert(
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
        );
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
