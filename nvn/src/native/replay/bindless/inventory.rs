//! Exact descriptor dependencies, independent of source-word map residency.
use super::*;
use crate::native::descriptor_slot::{Key, Registration, Value};
use crate::record::DescriptorPoolRef;

#[derive(Clone)]
struct Slot {
    pool: DescriptorPoolRef,
    index: u32,
    key: Key,
    registration: Option<Arc<Registration>>,
}

#[derive(Clone, Default)]
pub(super) struct HandleProof {
    slots: Vec<Slot>,
    null_bytes: Option<(u64, [u8; 32])>,
}

impl HandleProof {
    pub(super) fn has_dependencies(&self) -> bool {
        !self.slots.is_empty() || self.null_bytes.is_some()
    }
    fn slot(
        &mut self,
        runtime: &Runtime,
        pool: DescriptorPoolRef,
        index: u32,
    ) -> Result<Option<Arc<Registration>>, Error> {
        let key = runtime.descriptor_key(pool, index)?;
        let registration = runtime.descriptors.get(&key);
        self.slots.push(Slot {
            pool,
            index,
            key,
            registration: registration.clone(),
        });
        Ok(registration)
    }

    pub(super) fn current(&self, runtime: &Runtime) -> Result<bool, Error> {
        for slot in &self.slots {
            // Re-resolve canonical identity too: a virtual mapping can change
            // without registering another descriptor or changing the pool ref.
            let key = runtime.descriptor_key(slot.pool, slot.index)?;
            if key != slot.key
                || !match (&slot.registration, runtime.descriptors.get(&key)) {
                    (Some(old), Some(current)) => Arc::ptr_eq(old, &current),
                    (None, None) => true,
                    _ => false,
                }
            {
                return Ok(false);
            }
        }
        if let Some((address, expected)) = &self.null_bytes {
            if runtime.gpu_read(*address, 32)?.as_slice() != expected {
                return Ok(false);
            }
        }
        Ok(true)
    }
}

impl Executor {
    pub(super) fn classify_bindless_handle(
        &mut self,
        runtime: &Runtime,
        r: &shader::Resource,
        raw: u32,
        prepared_views: &mut HashMap<u64, Vec<AttachedTexture>>,
    ) -> Result<(Option<Entry>, HandleProof), Error> {
        let mut proof = HandleProof::default();
        let pool = self.images.texture_pool.ok_or(Error::Argument)?;
        let id = raw & 0xfffff;
        if id >= pool.count {
            return Ok((None, proof));
        }
        let registration = proof.slot(runtime, pool, id)?;
        let Some(attached) = registration.as_ref().and_then(|r| r.texture()) else {
            if raw != 0 || registration.is_some() {
                return Ok((None, proof));
            }
            let bytes: [u8; 32] = runtime
                .gpu_read(pool.addr.value(), 32)?
                .try_into()
                .map_err(|_| Error::Argument)?;
            proof.null_bytes = Some((pool.addr.value(), bytes));
            if bytes != [0; 32] {
                return Ok((None, proof));
            }
            if !self.gpu.null_image_descriptor_supported() {
                return Err(Error::Unsupported("NVN null sampled image requires Vulkan nullDescriptor; no dummy-image fallback".into()));
            }
            return Ok((
                Some(Entry {
                    attached: None,
                    sampler: Some(self.unused_sampler(r.sampler_type & 0x400 != 0)?),
                }),
                proof,
            ));
        };
        let texture = runtime
            .textures
            .get(&attached.serial.value())
            .ok_or(Error::Object(attached.serial.value()))?;
        let target = attached
            .view
            .filter(|v| v.set_target)
            .map_or(texture.desc.target, |v| u32::from(v.target));
        let expected = if r.sampler_type & 0x100 != 0 { 4 } else { 1 };
        if target != expected || texture.desc.samples > 1 {
            return Ok((None, proof));
        }
        let format = attached
            .view
            .filter(|v| v.set_format)
            .map_or(texture.desc.format, |v| u32::from(v.format));
        let info = layout::format_info(format)
            .map_err(|e| Error::Unsupported(format!("native texture view format: {e:?}")))?;
        let sampled_format = if attached
            .view
            .is_some_and(|v| v.set_depth_stencil_mode && v.depth_stencil_mode == 1)
        {
            vk::graphics::api::Format::S8_UINT
        } else {
            info.format
        };
        if super::super::answers::sampled_class(sampled_format)
            != match r.sampled_class() {
                shader::SampleClass::Float => 0,
                shader::SampleClass::Sint => shader::TEX_SAMPLE_SINT,
                shader::SampleClass::Uint => shader::TEX_SAMPLE_UINT,
            }
        {
            return Ok((None, proof));
        }
        if r.sampler_type & 0x400 != 0
            && (!info.depth
                || attached
                    .view
                    .is_some_and(|v| v.set_depth_stencil_mode && v.depth_stencil_mode != 0))
        {
            return Ok((None, proof));
        }
        let sampler = if r.separate {
            None
        } else {
            let Some(pool) = self.images.sampler_pool else {
                return Ok((None, proof));
            };
            let id = raw >> 20;
            if id >= pool.count {
                return Ok((None, proof));
            }
            match proof.slot(runtime, pool, id)?.as_ref().map(|r| r.value) {
                Some(Value::Sampler(parameters)) => Some(self.sampler(parameters)?),
                _ => return Ok((None, proof)),
            }
        };
        let views = prepared_views.entry(attached.serial.value()).or_default();
        if !views.contains(&attached) {
            let (_prepared_view, _format, _extent) = self.texture_view(runtime, attached, false)?;
            views.push(attached);
        }
        Ok((
            Some(Entry {
                attached: Some(attached),
                sampler,
            }),
            proof,
        ))
    }

    pub(super) fn refresh_bindless_inventory(
        &mut self,
        runtime: &Runtime,
        r: &shader::Resource,
        old: &Arc<Table>,
    ) -> Result<Option<Arc<Table>>, Error> {
        let mut proofs = None;
        let mut entries = None;
        let mut prepared_views = HashMap::new();
        for (&raw, proof) in old.proofs.iter() {
            if proof.current(runtime)? {
                continue;
            }
            let (entry, proof) =
                self.classify_bindless_handle(runtime, r, raw, &mut prepared_views)?;
            match (old.handles[&raw], entry) {
                (None, None) => {}
                (Some(index), Some(entry)) => {
                    entries.get_or_insert_with(|| old.entries.to_vec())[index as usize] = entry;
                }
                // The actual validity class changed. The ordinary builder
                // compacts the current inventory and reconstructs its map.
                _ => return Ok(None),
            }
            proofs
                .get_or_insert_with(|| (*old.proofs).clone())
                .insert(raw, proof);
        }
        let Some(proofs) = proofs else {
            return Ok(Some(old.clone()));
        };
        let (entries, leases) = if let Some(entries) = entries {
            let leases = self.texture_owners.lease(
                entries
                    .iter()
                    .filter_map(|e| e.attached.map(|a| a.serial.value())),
            );
            (Arc::from(entries), leases)
        } else {
            (old.entries.clone(), old._leases.clone())
        };
        self.bindless.inventory_reuses += 1;
        let n = self.bindless.inventory_reuses;
        if n.is_power_of_two() {
            eprintln!(
                "nvn: bindless inventory generations refreshed={n} descriptor_slots={} descriptors={}; exact slot witnesses updated, source-word classification and GPU lookup upload reused",
                proofs.values().map(|p| p.slots.len()).sum::<usize>(),
                entries.len()
            );
        }
        Ok(Some(Arc::new(Table {
            source: old.source.clone(),
            pools: old.pools,
            map: old.map.clone(),
            entries,
            word_indices: old.word_indices.clone(),
            handles: old.handles.clone(),
            proofs: Arc::new(proofs),
            _leases: leases,
        })))
    }
}
