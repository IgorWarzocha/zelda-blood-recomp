//! Typed buffer textures retain their exact native buffer, format and range.
use super::{super::GameRenderer, DescriptorBinding, ImageBinding};
use crate::{Error, gpu::descriptor_heap};
use ash::vk;

pub(super) struct View {
    pub identity: crate::gpu::resource_identity::Identity,
    pub handle: vk::BufferView,
    pub buffer: u64,
    pub offset: u64,
    pub size: u64,
    pub uniform: bool,
    pub storage: bool,
    pub heap_uniform: Option<descriptor_heap::Bytes>,
    pub heap_storage: Option<descriptor_heap::Bytes>,
}

pub(super) fn is_texel(kind: vk::DescriptorType) -> bool {
    matches!(
        kind,
        vk::DescriptorType::UNIFORM_TEXEL_BUFFER | vk::DescriptorType::STORAGE_TEXEL_BUFFER
    )
}

impl GameRenderer {
    pub fn create_texel_buffer_view(
        &mut self,
        id: u64,
        buffer: u64,
        offset: u64,
        size: u64,
        format: vk::Format,
    ) -> Result<(), Error> {
        if self.is_faulted() {
            return Err(Error::Device);
        }
        if self.graphics.texels.contains_key(&id) {
            return Err(Error::Phase);
        }
        let owner = self.buffers.get(&buffer).ok_or(Error::Missing)?;
        let bytes = super::vertex::format_size(format)
            .or_else(|_| super::upload::block(format).map(|(_, _, b)| u64::from(b)))?;
        if size == 0
            || size % bytes != 0
            || offset.checked_add(size).is_none_or(|end| end > owner.size)
            || size / bytes > u64::from(self.adapter.limits.max_texel_buffer_elements)
        {
            return Err(Error::Memory);
        }
        let features = unsafe {
            self.loaded
                .instance()
                .get_physical_device_format_properties(self.adapter.physical, format)
        }
        .buffer_features;
        let uniform = features.contains(vk::FormatFeatureFlags::UNIFORM_TEXEL_BUFFER);
        let storage = features.contains(vk::FormatFeatureFlags::STORAGE_TEXEL_BUFFER);
        if !uniform && !storage {
            return Err(Error::Unsupported);
        }
        let mut usage = vk::BufferUsageFlags::empty();
        for (index, supported, flag) in [
            (0, uniform, vk::BufferUsageFlags::UNIFORM_TEXEL_BUFFER),
            (1, storage, vk::BufferUsageFlags::STORAGE_TEXEL_BUFFER),
        ] {
            if !supported {
                continue;
            }
            let texel = if matches!(bytes, 3 | 6 | 12 | 24) {
                bytes / 3
            } else {
                bytes
            };
            let alignment = if self.logical.texel_single_alignment[index] {
                self.logical.texel_alignment[index].min(texel)
            } else {
                self.logical.texel_alignment[index]
            };
            if offset % alignment.max(1) != 0 {
                return Err(Error::Memory);
            }
            usage |= flag;
        }
        if !self.logical.maintenance5 && !(uniform && storage) {
            eprintln!(
                "vk.texel_view: format-specific view usage requires maintenance5 on this device"
            );
            return Err(Error::Unsupported);
        }
        let mut view_usage = vk::BufferUsageFlags2CreateInfoKHR::default().usage(
            vk::BufferUsageFlags2KHR::from_raw(u64::from(usage.as_raw())),
        );
        let mut info = vk::BufferViewCreateInfo::default()
            .buffer(owner.buffer)
            .format(format)
            .offset(offset)
            .range(size);
        if self.logical.maintenance5 {
            info = info.push_next(&mut view_usage);
        }
        let handle = unsafe { self.logical.device.create_buffer_view(&info, None) }
            .map_err(|_| Error::Unsupported)?;
        let heap_bytes = (|| {
            let Some(native) = &self.logical.native_graphics else {
                return Ok((None, None));
            };
            let address = self.buffer_device_address(buffer, offset, size)?;
            let info = descriptor_heap::TexelInfo::new(format, address, size);
            let encode = |kind: vk::DescriptorType,
                          supported: bool|
             -> Result<Option<descriptor_heap::Bytes>, Error> {
                if !supported {
                    return Ok(None);
                }
                let mut bytes = descriptor_heap::Bytes::new(native.heap.properties.image_size)?;
                native.heap.resource(
                    &self.logical.device,
                    &descriptor_heap::ResourceInfo::new(kind, &info),
                    bytes.as_mut_slice(),
                )?;
                Ok(Some(bytes))
            };
            Ok((
                encode(vk::DescriptorType::UNIFORM_TEXEL_BUFFER, uniform)?,
                encode(vk::DescriptorType::STORAGE_TEXEL_BUFFER, storage)?,
            ))
        })();
        let (heap_uniform, heap_storage) = match heap_bytes {
            Ok(bytes) => bytes,
            Err(error) => {
                unsafe {
                    self.logical.device.destroy_buffer_view(handle, None);
                }
                return Err(error);
            }
        };
        self.graphics.texels.insert(
            id,
            View {
                identity: crate::gpu::resource_identity::Identity::new(),
                handle,
                buffer,
                offset,
                size,
                uniform,
                storage,
                heap_uniform,
                heap_storage,
            },
        );
        self.graphics.texel_view_owners.insert(buffer);
        Ok(())
    }

    pub fn destroy_texel_buffer_view(&mut self, id: u64) -> Result<(), Error> {
        if self.is_faulted() {
            return Err(Error::Device);
        }
        let view = self.graphics.texels.remove(&id).ok_or(Error::Missing)?;
        self.graphics.texel_view_owners.remove(view.buffer);
        self.defer_release(move |device| unsafe { device.destroy_buffer_view(view.handle, None) });
        Ok(())
    }

    pub(in crate::gpu::game) fn has_texel_buffer_views(&self, buffer: u64) -> bool {
        self.graphics.texel_view_owners.contains(buffer)
    }

    pub(in crate::gpu::game) fn texel_buffer_range(
        &self,
        id: u64,
    ) -> Result<(u64, u64, u64), Error> {
        let view = self.graphics.texels.get(&id).ok_or(Error::Missing)?;
        Ok((view.buffer, view.offset, view.size))
    }

    pub(super) fn validate_texel_descriptor(
        &self,
        kind: vk::DescriptorType,
        bound: &ImageBinding,
        validation: &mut super::draw::preflight::Validation,
    ) -> vk::BufferView {
        let Some(view) = bound.view.and_then(|id| self.graphics.texels.get(&id)) else {
            validation.require(
                false,
                Error::Missing,
                format_args!(
                    "texel binding={} element={} missing view={:?}",
                    bound.binding, bound.element, bound.view
                ),
            );
            return vk::BufferView::null();
        };
        let supported = match kind {
            vk::DescriptorType::UNIFORM_TEXEL_BUFFER => view.uniform,
            vk::DescriptorType::STORAGE_TEXEL_BUFFER => view.storage,
            _ => false,
        };
        validation.require(
            supported,
            Error::Unsupported,
            format_args!(
                "texel binding={} kind={kind:?} unsupported native format feature",
                bound.binding
            ),
        );
        validation.require(
            bound.sampler.is_none(),
            Error::Pipeline,
            format_args!("texel binding={} has sampler", bound.binding),
        );
        view.handle
    }

    pub(in crate::gpu::game) fn note_texel_bindings(
        &mut self,
        images: &[ImageBinding],
        declared: &[DescriptorBinding],
    ) -> Result<(), Error> {
        let mut ranges = Vec::new();
        for binding in images {
            if declared
                .iter()
                .any(|d| d.binding == binding.binding && is_texel(d.kind))
            {
                ranges.push(self.texel_buffer_range(binding.view.ok_or(Error::Missing)?)?);
            }
        }
        self.note_buffer_ranges(ranges)
    }
}
