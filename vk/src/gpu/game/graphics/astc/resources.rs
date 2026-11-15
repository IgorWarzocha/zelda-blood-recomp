//! Decoder scratch and immutable bindings to the current physical source.
use super::tables::TABLES;
use crate::{
    Error,
    gpu::{
        buffer::Buffer,
        game::{GameRenderer, dependencies::Resource, graphics::TextureUpload},
        resource_identity::Identity,
    },
};
use ash::vk;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Source {
    identity: Identity,
    buffer: vk::Buffer,
    pub(super) offset: u64,
    range: u64,
}

impl Source {
    pub(super) fn direct(
        buffer: &Buffer,
        offset: u64,
        size: u64,
        limits: &vk::PhysicalDeviceLimits,
    ) -> Option<Self> {
        // The shader addresses uvec4 blocks. Other legal copy offsets and
        // sources wider than one descriptor retain bounded compressed scratch.
        if offset % 16 != 0 {
            return None;
        }
        let alignment = limits.min_storage_buffer_offset_alignment.max(16);
        let aligned = offset / alignment * alignment;
        let range = (buffer.capacity - aligned).min(u64::from(limits.max_storage_buffer_range));
        if offset - aligned + size > range {
            return None;
        }
        Some(Self {
            identity: buffer.identity,
            buffer: buffer.buffer,
            offset: aligned,
            range,
        })
    }

    fn scratch(buffer: &Buffer) -> Self {
        Self {
            identity: buffer.identity,
            buffer: buffer.buffer,
            offset: 0,
            range: buffer.size,
        }
    }

    fn info(self) -> vk::DescriptorBufferInfo {
        vk::DescriptorBufferInfo::default()
            .buffer(self.buffer)
            .offset(self.offset)
            .range(self.range)
    }
}

struct Binding {
    source: Source,
    pool: vk::DescriptorPool,
    set: vk::DescriptorSet,
}

impl Binding {
    fn create(
        device: &ash::Device,
        layout: vk::DescriptorSetLayout,
        source: Source,
        resources: &Resources,
    ) -> Result<Self, Error> {
        let pool = unsafe {
            device.create_descriptor_pool(
                &vk::DescriptorPoolCreateInfo::default()
                    .max_sets(1)
                    .pool_sizes(&[vk::DescriptorPoolSize::default()
                        .ty(vk::DescriptorType::STORAGE_BUFFER)
                        .descriptor_count(3)]),
                None,
            )
        }
        .map_err(|_| Error::Memory)?;
        let set = unsafe {
            device.allocate_descriptor_sets(
                &vk::DescriptorSetAllocateInfo::default()
                    .descriptor_pool(pool)
                    .set_layouts(&[layout]),
            )
        };
        let set = match set {
            Ok(sets) => sets[0],
            Err(_) => {
                unsafe { device.destroy_descriptor_pool(pool, None) };
                return Err(Error::Memory);
            }
        };
        let infos = [
            source.info(),
            Source::scratch(&resources.pixels).info(),
            Source::scratch(&resources.tables).info(),
        ];
        let writes = std::array::from_fn::<_, 3, _>(|i| {
            vk::WriteDescriptorSet::default()
                .dst_set(set)
                .dst_binding(i as u32)
                .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                .buffer_info(std::slice::from_ref(&infos[i]))
        });
        unsafe { device.update_descriptor_sets(&writes, &[]) };
        Ok(Self { source, pool, set })
    }

    fn destroy(self, device: &ash::Device) {
        unsafe { device.destroy_descriptor_pool(self.pool, None) };
    }
}

pub(super) struct Resources {
    pub(super) pixels: Buffer,
    pub(super) tables: Buffer,
    pub(super) blocks: Option<Buffer>,
    pub(super) staging: Option<Buffer>,
    binding: Option<Binding>,
    pub(super) tables_ready: bool,
}

impl Resources {
    pub(super) fn create(
        device: &ash::Device,
        memory: &vk::PhysicalDeviceMemoryProperties,
        input: Option<u64>,
        output: u64,
        uploads: Option<&[TextureUpload<'_>]>,
        source_size: u64,
    ) -> Result<Self, Error> {
        let mut buffers = Vec::new();
        let result = (|| {
            for (size, usage) in [
                (output, vk::BufferUsageFlags::TRANSFER_SRC),
                (TABLES.len() as u64, vk::BufferUsageFlags::TRANSFER_DST),
            ]
            .into_iter()
            .chain(input.map(|size| (size, vk::BufferUsageFlags::TRANSFER_DST)))
            {
                buffers.push(Buffer::device_local(
                    device,
                    memory,
                    size,
                    usage | vk::BufferUsageFlags::STORAGE_BUFFER,
                )?);
            }
            if let Some(uploads) = uploads {
                buffers.push(Buffer::upload_staging(device, memory, source_size)?);
                let staging = buffers.last_mut().unwrap();
                let mut offset = 0;
                for upload in uploads {
                    staging.upload(device, offset, upload.bytes)?;
                    offset += upload.bytes.len() as u64;
                }
            }
            Ok(())
        })();
        if let Err(error) = result {
            for buffer in buffers {
                buffer.destroy(device);
            }
            return Err(error);
        }
        let mut buffers = buffers.into_iter();
        Ok(Self {
            pixels: buffers.next().unwrap(),
            tables: buffers.next().unwrap(),
            blocks: input.and_then(|_| buffers.next()),
            staging: uploads.and_then(|_| buffers.next()),
            binding: None,
            tables_ready: false,
        })
    }

    pub(super) fn input_capacity(&self) -> u64 {
        self.blocks.as_ref().map_or(0, |blocks| blocks.size)
    }

    pub(super) fn fits(&self, input: Option<u64>, output: u64) -> bool {
        self.pixels.size >= output && input.is_none_or(|size| self.input_capacity() >= size)
    }

    pub(super) fn destroy(self, device: &ash::Device) {
        if let Some(binding) = self.binding {
            binding.destroy(device);
        }
        for buffer in [self.pixels, self.tables]
            .into_iter()
            .chain(self.blocks)
            .chain(self.staging)
        {
            buffer.destroy(device);
        }
    }
}

impl GameRenderer {
    pub(super) fn astc_binding(
        &mut self,
        resources: &mut Resources,
        direct: Option<Source>,
    ) -> Result<vk::DescriptorSet, Error> {
        let source = direct.unwrap_or_else(|| Source::scratch(resources.blocks.as_ref().unwrap()));
        if let Some(binding) = resources.binding.as_ref().filter(|b| b.source == source) {
            return Ok(binding.set);
        }
        let binding = Binding::create(
            &self.logical.device,
            self.graphics.astc.descriptors,
            source,
            resources,
        )?;
        let set = binding.set;
        if let Some(old) = resources.binding.replace(binding) {
            // The source incarnation/window changed. Never rewrite a set that
            // an earlier body can still consume, even when its handles match.
            self.defer_release(move |device| old.destroy(device));
        }
        Ok(set)
    }

    pub(super) fn retire_astc_resources(&mut self, resources: Resources) {
        for buffer in [&resources.pixels, &resources.tables]
            .into_iter()
            .chain(resources.blocks.iter())
            .chain(resources.staging.iter())
        {
            self.dependencies.forget(Resource::Buffer(buffer.buffer));
        }
        // These private scratch handles will never be recorded again. Their
        // already-recorded users and immutable descriptors still retire only
        // after the actual consuming body completes and resets its commands.
        self.defer_release(move |device| resources.destroy(device));
    }
}
