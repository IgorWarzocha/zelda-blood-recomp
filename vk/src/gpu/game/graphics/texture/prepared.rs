//! Two-phase native image creation: exact requirements precede physical allocation.
use super::*;
use crate::gpu::game::submission::DeviceLifetime;
use std::sync::Arc;

pub struct PreparedTexture {
    lifetime: Arc<DeviceLifetime>,
    storage: Option<Storage>,
}

enum Storage {
    Pooled(Texture),
    Unbound {
        handle: vk::Image,
        requirements: vk::MemoryRequirements,
        key: pool::Key,
        cube: bool,
        attachment_slices: bool,
    },
}

impl PreparedTexture {
    pub(super) fn pooled(lifetime: Arc<DeviceLifetime>, image: Texture) -> Self {
        Self {
            lifetime,
            storage: Some(Storage::Pooled(image)),
        }
    }

    pub(super) fn unbound(
        lifetime: Arc<DeviceLifetime>,
        handle: vk::Image,
        requirements: vk::MemoryRequirements,
        key: pool::Key,
        cube: bool,
        attachment_slices: bool,
    ) -> Self {
        Self {
            lifetime,
            storage: Some(Storage::Unbound {
                handle,
                requirements,
                key,
                cube,
                attachment_slices,
            }),
        }
    }

    /// The image's exact native allocation size, including driver alignment.
    pub fn allocation_bytes(&self) -> u64 {
        match self.storage.as_ref().expect("unconsumed image plan") {
            Storage::Pooled(image) => image.allocation_bytes,
            Storage::Unbound { requirements, .. } => requirements.size,
        }
    }

    /// Additional physical bytes; a completed pool lease already owns its memory.
    pub fn new_allocation_bytes(&self) -> u64 {
        match self.storage.as_ref().expect("unconsumed image plan") {
            Storage::Pooled(_) => 0,
            Storage::Unbound { requirements, .. } => requirements.size,
        }
    }
}

impl Drop for PreparedTexture {
    fn drop(&mut self) {
        match self.storage.take() {
            Some(Storage::Pooled(image)) => self
                .lifetime
                .image_pool
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .put(&self.lifetime.logical.device, image),
            Some(Storage::Unbound { handle, .. }) => unsafe {
                self.lifetime.logical.device.destroy_image(handle, None)
            },
            None => {}
        }
    }
}

impl GameRenderer {
    pub fn create_texture_prepared(
        &mut self,
        id: u64,
        mut prepared: PreparedTexture,
    ) -> Result<(), Error> {
        self.lifetime.check_device_faults()?;
        if !Arc::ptr_eq(&self.lifetime, &prepared.lifetime)
            || self.graphics.images.contains_key(&id)
            || self.graphics.views.contains_key(&id)
        {
            return Err(Error::Phase);
        }
        self.poll_completed()?;
        let image = match prepared.storage.as_ref().ok_or(Error::Phase)? {
            Storage::Pooled(_) => match prepared.storage.take().unwrap() {
                Storage::Pooled(image) => image,
                _ => unreachable!(),
            },
            Storage::Unbound {
                handle,
                requirements,
                key,
                cube,
                attachment_slices,
            } => {
                let memory = self
                    .logical
                    .allocator
                    .allocate_image(
                        *handle,
                        crate::gpu::memory::Request {
                            required: vk::MemoryPropertyFlags::DEVICE_LOCAL,
                            preferred: vk::MemoryPropertyFlags::empty(),
                            memory_type_bits: requirements.memory_type_bits,
                            dedicated: false,
                            map: false,
                        },
                    )
                    .map_err(|error| {
                        let error = crate::Error::from(crate::gpu::memory::AllocationFailure::Vulkan(error));
                        eprintln!("vk.texture_failure operation=allocate-image-memory id={id} error={error:?} requirements={requirements:?}");
                        error
                    })?;
                if let Err(error) = unsafe { memory.bind_image(*handle) } {
                    drop(memory);
                    eprintln!(
                        "vk.texture_failure operation=bind-image-memory id={id} error={error:?} requirements={requirements:?}"
                    );
                    return Err(Error::Memory);
                }
                let image = Texture {
                    handle: *handle,
                    memory,
                    allocation_bytes: requirements.size,
                    allocation_total: self.graphics.texture_memory.clone(),
                    format: key.format,
                    extent: vk::Extent3D {
                        width: key.extent.0,
                        height: key.extent.1,
                        depth: key.extent.2,
                    },
                    levels: key.levels,
                    layers: key.layers,
                    aspect: aspect(key.format),
                    usage: key.usage,
                    initialized: vec![
                        vk::ImageAspectFlags::empty();
                        (u64::from(key.levels) * u64::from(key.layers)) as usize
                    ],
                    generation: 0,
                    samples: key.samples,
                    view_formats: key.formats.clone(),
                    kind: key.kind,
                    cube: *cube,
                    attachment_slices: *attachment_slices,
                    pool_key: key.clone(),
                };
                self.graphics
                    .texture_memory
                    .allocated
                    .fetch_add(requirements.size, std::sync::atomic::Ordering::AcqRel);
                prepared.storage.take();
                image
            }
        };
        self.install_texture(id, image)
    }

    fn install_texture(&mut self, id: u64, image: Texture) -> Result<(), Error> {
        let (handle, aspect, levels, layers) =
            (image.handle, image.aspect, image.levels, image.layers);
        self.graphics.images.insert(id, image);
        self.note_texture_write(id)?;
        let command = self.begin_graphics()?;
        self.note_image_uses(command, [handle]);
        super::super::command::image_barrier(
            &self.logical.device,
            command,
            handle,
            aspect,
            levels,
            layers,
            vk::ImageLayout::UNDEFINED,
            vk::ImageLayout::GENERAL,
        );
        self.finish_graphics()
    }
}
