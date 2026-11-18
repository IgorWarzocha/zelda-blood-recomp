//! Immutable exact-binding heap snapshots use completion-retained shared owners.
use super::{Bound, Plan, descriptor_heap};
use crate::gpu::game::graphics::descriptors::ResolvedDescriptors;
use crate::{
    Error,
    gpu::game::{GameRenderer, buffer_pool::Kind},
};
use ash::vk;
use std::collections::HashMap;

fn align(value: usize, alignment: u64) -> Result<usize, Error> {
    let alignment = usize::try_from(alignment).map_err(|_| Error::Memory)?;
    if !alignment.is_power_of_two() {
        return Err(Error::Unsupported);
    }
    Ok(value.checked_add(alignment - 1).ok_or(Error::Memory)? & !(alignment - 1))
}
fn append(target: &mut Vec<u8>, alignment: u64, data: &[u8]) -> Result<u32, Error> {
    let at = align(target.len(), alignment)?;
    let offset = u32::try_from(at).map_err(|_| Error::Memory)?;
    target.resize(at, 0);
    target.extend_from_slice(data);
    Ok(offset)
}
fn array_offset(
    offsets: &mut HashMap<u32, (u32, u32)>,
    binding: u32,
    element: u32,
    offset: u32,
    stride: u64,
    sampler: bool,
) -> Result<(), Error> {
    let pair = offsets.entry(binding).or_insert((0, 0));
    let base = if sampler { &mut pair.1 } else { &mut pair.0 };
    if element == 0 {
        *base = offset;
    }
    let expected = u64::from(*base)
        .checked_add(
            u64::from(element)
                .checked_mul(stride)
                .ok_or(Error::Memory)?,
        )
        .ok_or(Error::Memory)?;
    if expected != u64::from(offset) {
        return Err(Error::Phase);
    }
    Ok(())
}

impl GameRenderer {
    pub(in crate::gpu::game) fn native_heap_descriptors(
        &self,
        pipeline_id: u64,
        plan: &Plan,
        declared: &[super::super::DescriptorBinding],
        buffers: &[crate::gpu::game::BufferBinding],
        images: &[super::super::ImageBinding],
    ) -> Result<(Bound, super::super::descriptors::Uses), Error> {
        let mut validation = super::super::draw::preflight::Validation::default();
        let resolved = self.validate_descriptors(
            declared,
            buffers,
            images,
            &self.adapter.limits,
            &mut validation,
        );
        validation.result()?;
        let uses = self.descriptor_uses(&resolved)?;
        self.heap_descriptors(pipeline_id, plan, resolved)
            .map(|bound| (bound, uses))
    }

    pub(in crate::gpu::game::graphics) fn heap_descriptors(
        &self,
        pipeline_id: u64,
        plan: &Plan,
        resolved: ResolvedDescriptors,
    ) -> Result<Bound, Error> {
        let native = self
            .logical
            .native_graphics
            .as_ref()
            .ok_or(Error::Unsupported)?;
        let heap = &native.heap;
        let props = &heap.properties;
        let key = self.heap_snapshot_key(plan, &resolved)?;
        if let Some(bound) = self
            .graphics
            .heap_cache
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(&key)
        {
            bound.capture(pipeline_id, self.logical.pipeline_capture.as_ref())?;
            return Ok(bound);
        }
        let mut resources = vec![
            0;
            props
                .resource_reserved
                .try_into()
                .map_err(|_| Error::Memory)?
        ];
        let mut samplers = vec![
            0;
            props
                .sampler_reserved
                .try_into()
                .map_err(|_| Error::Memory)?
        ];
        let mut offsets = HashMap::new();
        for (entry, identity) in resolved.buffers.iter().zip(&key.buffers) {
            let info = &entry.info;
            let (binding, element, kind) = entry.slot;
            let range = descriptor_heap::AddressRange {
                address: identity.address,
                size: info.range,
            };
            let mut bytes = descriptor_heap::Bytes::new(props.buffer_size)?;
            heap.resource(
                &self.logical.device,
                &descriptor_heap::ResourceInfo::new(kind, &range),
                bytes.as_mut_slice(),
            )?;
            let offset = append(
                &mut resources,
                props.buffer_descriptor_alignment,
                bytes.as_slice(),
            )?;
            array_offset(
                &mut offsets,
                binding,
                element,
                offset,
                props.buffer_size,
                false,
            )?;
        }
        let mut null_sampled = None;
        for entry in &resolved.images {
            let info = &entry.info;
            let (binding, element, kind) = entry.slot;
            let (view, sampler) = entry.source;
            if super::super::texel::is_texel(kind) {
                let view = self
                    .graphics
                    .texels
                    .get(&view.ok_or(Error::Missing)?)
                    .ok_or(Error::Missing)?;
                let bytes = if kind == vk::DescriptorType::UNIFORM_TEXEL_BUFFER {
                    &view.heap_uniform
                } else {
                    &view.heap_storage
                };
                let bytes = bytes.as_ref().ok_or(Error::Unsupported)?;
                let offset = append(
                    &mut resources,
                    props.image_descriptor_alignment,
                    bytes.as_slice(),
                )?;
                array_offset(
                    &mut offsets,
                    binding,
                    element,
                    offset,
                    props.image_size,
                    false,
                )?;
                continue;
            }
            if kind != vk::DescriptorType::SAMPLER {
                let bytes = if let Some(view) = view {
                    let view = self.graphics.views.get(&view).ok_or(Error::Missing)?;
                    let index = usize::from(kind == vk::DescriptorType::STORAGE_IMAGE)
                        + if info.image_layout
                            == vk::ImageLayout::ATTACHMENT_FEEDBACK_LOOP_OPTIMAL_EXT
                        {
                            2
                        } else {
                            0
                        };
                    view.heap[index]
                        .as_ref()
                        .ok_or(Error::Unsupported)?
                        .as_slice()
                } else {
                    // Native nullDescriptor semantics, not a dummy image or
                    // fabricated successful guest access. Fault checks remain.
                    if !matches!(
                        kind,
                        vk::DescriptorType::SAMPLED_IMAGE
                            | vk::DescriptorType::COMBINED_IMAGE_SAMPLER
                    ) {
                        return Err(Error::Unsupported);
                    }
                    if null_sampled.is_none() {
                        let mut bytes = descriptor_heap::Bytes::new(props.image_size)?;
                        heap.resource(
                            &self.logical.device,
                            &descriptor_heap::ResourceInfo::new(
                                vk::DescriptorType::SAMPLED_IMAGE,
                                std::ptr::null::<()>(),
                            ),
                            bytes.as_mut_slice(),
                        )?;
                        null_sampled = Some(bytes);
                    }
                    null_sampled.as_ref().ok_or(Error::Phase)?.as_slice()
                };
                let offset = append(&mut resources, props.image_descriptor_alignment, bytes)?;
                array_offset(
                    &mut offsets,
                    binding,
                    element,
                    offset,
                    props.image_size,
                    false,
                )?;
            }
            if matches!(
                kind,
                vk::DescriptorType::SAMPLER | vk::DescriptorType::COMBINED_IMAGE_SAMPLER
            ) {
                let sampler = self
                    .graphics
                    .samplers
                    .get(&sampler.ok_or(Error::Missing)?)
                    .ok_or(Error::Missing)?;
                let bytes = sampler.heap.as_ref().ok_or(Error::Unsupported)?.as_slice();
                let offset = append(&mut samplers, props.sampler_descriptor_alignment, bytes)?;
                array_offset(
                    &mut offsets,
                    binding,
                    element,
                    offset,
                    props.sampler_size,
                    true,
                )?;
                if kind == vk::DescriptorType::SAMPLER {
                    array_offset(
                        &mut offsets,
                        binding,
                        element,
                        offset,
                        props.sampler_size,
                        false,
                    )?;
                }
            }
        }
        resources.resize(resources.len().max(props.resource_alignment as usize), 0);
        samplers.resize(samplers.len().max(props.sampler_alignment as usize), 0);
        if resources.len() as u64 > props.max_resource_size
            || samplers.len() as u64 > props.max_sampler_size
        {
            return Err(Error::Memory);
        }
        let mut data = Vec::new();
        let mut root_offsets = [None; 8];
        for stage in plan.stages.iter() {
            let at = align(data.len(), 8)?;
            data.resize(at, 0);
            let root = stage
                .push_offset
                .checked_sub(plan.push_base)
                .ok_or(Error::Phase)?
                / 8;
            *root_offsets.get_mut(root as usize).ok_or(Error::Phase)? = Some(at);
            let words = stage
                .bindings
                .iter()
                .map(|b| b.local as usize + 1)
                .max()
                .unwrap_or(1);
            data.resize(
                at.checked_add(words.checked_mul(8).ok_or(Error::Memory)?)
                    .ok_or(Error::Memory)?,
                0,
            );
            for binding in stage.bindings.iter() {
                let &(resource, sampler) = offsets.get(&binding.global).ok_or(Error::Missing)?;
                let at = at + binding.local as usize * 8;
                data[at..at + 4].copy_from_slice(&resource.to_ne_bytes());
                data[at + 4..at + 8].copy_from_slice(&sampler.to_ne_bytes());
            }
        }
        let resource_base = append(&mut data, props.resource_alignment, &resources)? as u64;
        let sampler_base = append(&mut data, props.sampler_alignment, &samplers)? as u64;
        let buffer = self.pooled_buffer(Kind::DescriptorHeap, data.len() as u64)?;
        let result = (|| {
            buffer.upload(&self.logical.device, 0, &data)?;
            let address = unsafe {
                self.logical.device.get_buffer_device_address(
                    &vk::BufferDeviceAddressInfo::default().buffer(buffer.buffer),
                )
            };
            if address == 0 {
                return Err(Error::Memory);
            }
            let mut roots = [0; 8];
            for (root, offset) in roots.iter_mut().zip(root_offsets) {
                if let Some(offset) = offset {
                    *root = address.checked_add(offset as u64).ok_or(Error::Memory)?;
                }
            }
            let details = self.logical.pipeline_capture.as_ref().map(|_| format!("base_address={address:#x}\nroot_addresses={roots:x?}\nresource_base={resource_base}\nresource_size={}\nsampler_base={sampler_base}\nsampler_size={}\nbinding_byte_offsets={offsets:?}\n",resources.len(),samplers.len()));
            Ok((
                descriptor_heap::AddressRange {
                    address: address.checked_add(resource_base).ok_or(Error::Memory)?,
                    size: resources.len() as u64,
                },
                descriptor_heap::AddressRange {
                    address: address.checked_add(sampler_base).ok_or(Error::Memory)?,
                    size: samplers.len() as u64,
                },
                roots,
                details,
            ))
        })();
        match result {
            Ok((resource, sampler, roots, details)) => {
                let captured = self.logical.pipeline_capture.as_ref().map(|_| data);
                let bound = Bound {
                    storage: super::snapshot::Storage::new(
                        buffer,
                        self.lifetime.clone(),
                        captured,
                        details,
                    ),
                    resource,
                    sampler,
                    roots,
                    push_base: plan.push_base,
                    root_count: plan
                        .stages
                        .iter()
                        .map(|s| ((s.push_offset - plan.push_base) / 8) as usize + 1)
                        .max()
                        .unwrap_or(0),
                };
                bound.capture(pipeline_id, self.logical.pipeline_capture.as_ref())?;
                self.graphics
                    .heap_cache
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .insert(key, bound.clone());
                Ok(bound)
            }
            Err(error) => {
                self.lifetime.recycle_buffer(Kind::DescriptorHeap, buffer);
                Err(error)
            }
        }
    }
}
