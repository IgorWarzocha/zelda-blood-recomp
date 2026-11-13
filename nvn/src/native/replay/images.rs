use super::{Error, Executor, Runtime};
use crate::record::{AttachedTexture, BindHandles, DescriptorPoolRef, Operand};
use std::collections::HashMap;
use vk::graphics::{ImageBinding, api as v};
mod sampler_use;

pub(super) enum ResolvedImage {
    Registered(AttachedTexture, Option<ResolvedSampler>),
    /// NVN's zero sampled handle with an empty, unregistered descriptor.
    Null,
}

pub(super) enum ResolvedSampler {
    Registered([u8; 44]),
    /// The SPIR-V binding never consumes sampler state, but Vulkan still
    /// requires a valid sampler in its combined image descriptor.
    Unused,
}

pub(super) struct Images {
    pub(super) textures: [[u64; 128]; 8],
    pub(super) samplers: [[u64; 128]; 8],
    pub(super) images: [[u64; 32]; 8],
    pub(super) texture_pool: Option<DescriptorPoolRef>,
    pub(super) sampler_pool: Option<DescriptorPoolRef>,
    sampler_ids: HashMap<[u8; 44], u64>,
    sampler_use: sampler_use::Usage,
}

impl Default for Images {
    fn default() -> Self {
        Self {
            textures: [[0; 128]; 8],
            samplers: [[0; 128]; 8],
            images: [[0; 32]; 8],
            texture_pool: None,
            sampler_pool: None,
            sampler_ids: HashMap::new(),
            sampler_use: Default::default(),
        }
    }
}

impl Images {
    pub(super) fn capture_sampler_parameters(&self, id: u64) -> Option<&[u8; 44]> {
        self.sampler_ids
            .iter()
            .find_map(|(parameters, &sampler)| (sampler == id).then_some(parameters))
    }
}

impl Executor {
    pub(super) fn bind_handles(
        &mut self,
        binding: &BindHandles,
        image: bool,
        sampler: bool,
    ) -> Result<(), Error> {
        let stage = usize::try_from(binding.stage)
            .ok()
            .filter(|&n| n < 8)
            .ok_or(Error::Argument)?;
        let first = usize::try_from(binding.first).map_err(|_| Error::Argument)?;
        let count = usize::try_from(binding.count)
            .ok()
            .filter(|&n| n <= 32)
            .ok_or(Error::Argument)?;
        let Operand::Immediate(handles) = &binding.handles else {
            return Err(Error::Unsupported("unprepared deferred handle bind".into()));
        };
        let array: &mut [u64] = if image {
            &mut self.images.images[stage]
        } else if sampler {
            &mut self.images.samplers[stage]
        } else {
            &mut self.images.textures[stage]
        };
        array
            .get_mut(first..first.checked_add(count).ok_or(Error::Argument)?)
            .ok_or(Error::Argument)?
            .copy_from_slice(&handles[..count]);
        Ok(())
    }

    pub(super) fn resolved_image(
        &self,
        runtime: &Runtime,
        shader: &shader::TranslatedShader,
        resource: &shader::Resource,
        element: u16,
        image: bool,
    ) -> Result<ResolvedImage, Error> {
        if resource.native_table != 0 || !resource.native_word_code.is_empty() {
            return Err(Error::Unsupported("native bindless image table".into()));
        }
        let stage = super::descriptors::nvn_stage(shader.stage);
        let slot = usize::try_from(resource.slot)
            .map_err(|_| Error::Argument)?
            .checked_add(usize::from(element))
            .ok_or(Error::Argument)?;
        let handle = if image {
            *self.images.images[stage].get(slot).ok_or(Error::Argument)?
        } else {
            *self.images.textures[stage]
                .get(slot)
                .ok_or(Error::Argument)?
        };
        self.resolved_handle(runtime, shader, resource, handle, image)
    }

    pub(super) fn resolved_handle(
        &self,
        runtime: &Runtime,
        shader: &shader::TranslatedShader,
        resource: &shader::Resource,
        handle: u64,
        image: bool,
    ) -> Result<ResolvedImage, Error> {
        let texture_id = (handle & 0xfffff) as u32;
        let pool = self
            .images
            .texture_pool
            .ok_or_else(|| Error::Unsupported("no texture pool bound".into()))?;
        if texture_id >= pool.count {
            return Err(Error::Argument);
        }
        let attached = match runtime.texture_descriptor(pool, texture_id)? {
            Some(attached) => attached,
            None if !image && handle == 0 => {
                // Do not turn a nonzero missing handle, stale registration or
                // malformed descriptor into black. The explicit zero binding
                // and empty TIC together identify NVN's null sampled image.
                let key = runtime.descriptor_key(pool, texture_id)?;
                if runtime.descriptors.contains_key(&key) {
                    return Err(runtime.descriptor_missing("texture", pool, texture_id));
                }
                let bytes = runtime.gpu_read(pool.addr.value(), 32)?;
                if bytes.iter().any(|&b| b != 0) {
                    return Err(runtime.descriptor_missing("texture", pool, texture_id));
                }
                if !self.gpu.null_image_descriptor_supported() {
                    return Err(Error::Unsupported("NVN null sampled image requires Vulkan nullDescriptor; no dummy-image fallback".into()));
                }
                return Ok(ResolvedImage::Null);
            }
            None => return Err(runtime.descriptor_missing("texture", pool, texture_id)),
        };
        let sampler = if image || resource.separate || resource.sampler_type & 0xff == 2 {
            None
        } else if resource.native_table == 0 && self.sampler_is_unused(shader, resource) {
            Some(ResolvedSampler::Unused)
        } else {
            let sampler_id = ((handle >> 20) & 0xfff) as u32;
            let pool = self
                .images
                .sampler_pool
                .ok_or_else(|| Error::Unsupported("no sampler pool bound".into()))?;
            if sampler_id >= pool.count {
                return Err(Error::Argument);
            }
            let key = runtime.descriptor_key(pool, sampler_id)?;
            Some(match runtime.descriptors.get(&key).map(|r| r.value) {
                Some(super::super::descriptor_slot::Value::Sampler(parameters)) => {
                    ResolvedSampler::Registered(parameters)
                }
                _ => {
                    let description = runtime
                        .textures
                        .get(&attached.serial.value())
                        .map(|texture| texture.desc);
                    return Err(runtime.descriptor_missing("sampler", pool, sampler_id).context(format!("combined texture handle {handle:#x}, resolved texture serial {}, view {:?}, description {description:?}",attached.serial.value(),attached.view)));
                }
            })
        };
        Ok(ResolvedImage::Registered(attached, sampler))
    }

    pub(super) fn image_bindings(
        &mut self,
        runtime: &Runtime,
        shader: &shader::TranslatedShader,
    ) -> Result<Vec<ImageBinding>, Error> {
        let mut bindings = Vec::new();
        for (resources, image) in [(&shader.textures, false), (&shader.images, true)] {
            for resource in resources {
                if resource.native_table == 1 {
                    bindings.extend(self.bindless_images(runtime, shader, resource)?);
                    continue;
                }
                for element in 0..resource.count.max(1) {
                    let resolved =
                        self.resolved_image(runtime, shader, resource, element, image).map_err(|error| {
                            let stage=super::descriptors::nvn_stage(shader.stage);
                            let slot=i64::from(resource.slot)+i64::from(element);
                            let handle=usize::try_from(slot).ok().and_then(|slot|if image {self.images.images[stage].get(slot)}else{self.images.textures[stage].get(slot)}).copied();
                            error.context(format!("shader image binding: key={:?}, input={:?}, stage={:?}, storage={image}, set={}, binding={}, slot={}, element={element}, count={}, cbuf={}, handle_word={:#x}, type={:#x}, flags={:#x}, separate={}, bound_handle={handle:#x?}, texture_pool={:?}, sampler_pool={:?}",shader.cache_key,shader.input_id,shader.stage,resource.set,resource.binding,resource.slot,resource.count,resource.cbuf_slot,resource.handle,resource.sampler_type,resource.flags,resource.separate,self.images.texture_pool,self.images.sampler_pool))
                        })?;
                    let ResolvedImage::Registered(attached, sampler) = resolved else {
                        // The native null image supplies defined zero sample
                        // results. Vulkan still requires a real sampler, but
                        // no sampler parameter can change this image's result.
                        let sampler = if resource.separate {
                            None
                        } else {
                            Some(self.unused_sampler(resource.sampler_type & 0x400 != 0)?)
                        };
                        bindings.push(ImageBinding {
                            binding: u32::from(resource.binding),
                            element: u32::from(element),
                            view: None,
                            sampler,
                            storage_write: None,
                        });
                        static REPORTED: std::sync::Once = std::sync::Once::new();
                        REPORTED.call_once(|| eprintln!("nvn: explicit zero sampled-texture handles use native Vulkan null descriptors; nonzero unregistered handles remain errors"));
                        continue;
                    };
                    if image {
                        // Publish allocation-scoped admission before GPU setup;
                        // partial canonical masks do not weaken this ownership.
                        runtime.pending_texture_write(attached.serial.value())?;
                        self.bindless_image_write(runtime, attached)?;
                    }
                    let (view, _, _) = self.texture_view(runtime, attached, image).map_err(|error| {
                        error.context(format!(
                            "resolve bound texture: shader={:?} stage={:?} binding={} element={element} storage={image} attached={attached:?}",
                            shader.cache_key, shader.stage, resource.binding
                        ))
                    })?;
                    let sampler = match sampler {
                        Some(ResolvedSampler::Registered(parameters)) => {
                            Some(self.sampler(parameters)?)
                        }
                        Some(ResolvedSampler::Unused) => {
                            Some(self.unused_sampler(resource.sampler_type & 0x400 != 0)?)
                        }
                        None => None,
                    };
                    bindings.push(ImageBinding {
                        binding: u32::from(resource.binding),
                        element: u32::from(element),
                        view: Some(view),
                        sampler,
                        storage_write: None,
                    });
                }
            }
        }
        Ok(bindings)
    }

    pub(super) fn image_written(
        &mut self,
        runtime: &Runtime,
        shader: &shader::TranslatedShader,
    ) -> Result<(), Error> {
        for resource in &shader.images {
            for element in 0..resource.count.max(1) {
                let ResolvedImage::Registered(attached, _) =
                    self.resolved_image(runtime, shader, resource, element, true)?
                else {
                    return Err(Error::Unsupported("null storage image".into()));
                };
                self.texture_written(runtime, attached)?;
            }
        }
        Ok(())
    }

    pub(in crate::native::replay) fn native_sampler(
        &mut self,
        parameters: [u8; 44],
    ) -> Result<u64, Error> {
        let mut host = parameters;
        for mode in &mut host[2..5] {
            // Host border addressing alone cannot implement GL wrap variants.
            // Keep raw modes for native coordinate lowering and its executed
            // capability guard; declaration does not prove a mode executed.
            if matches!(*mode, 0 | 2 | 4) {
                *mode = 5;
            }
        }
        self.sampler(host).map_err(|error| {
            error.context(format!(
                "native sampler raw_wrap={:?} host_wrap={:?} parameters={parameters:02x?}",
                &parameters[2..5],
                &host[2..5],
            ))
        })
    }

    pub(super) fn sampler(&mut self, parameters: [u8; 44]) -> Result<u64, Error> {
        if let Some(&id) = self.images.sampler_ids.get(&parameters) {
            return Ok(id);
        }
        if parameters[7] != 0 {
            return Err(Error::Unsupported("sampler min/max reduction".into()));
        }
        let f = |at| f32::from_le_bytes(parameters[at..at + 4].try_into().unwrap());
        let wrap = |mode| {
            Ok(match mode {
                1 => v::SamplerAddressMode::REPEAT,
                3 => v::SamplerAddressMode::MIRROR_CLAMP_TO_EDGE,
                6 => v::SamplerAddressMode::MIRRORED_REPEAT,
                7 => v::SamplerAddressMode::CLAMP_TO_EDGE,
                5 => v::SamplerAddressMode::CLAMP_TO_BORDER,
                _ => {
                    return Err(Error::Unsupported(format!(
                        "sampler wrap mode {mode}; requires native coordinate lowering or is invalid"
                    )));
                }
            })
        };
        let border = [f(24), f(28), f(32), f(36)];
        let border = if border == [0.; 4] {
            v::BorderColor::FLOAT_TRANSPARENT_BLACK
        } else if border == [0., 0., 0., 1.] {
            v::BorderColor::FLOAT_OPAQUE_BLACK
        } else if border == [1.; 4] {
            v::BorderColor::FLOAT_OPAQUE_WHITE
        } else {
            return Err(Error::Unsupported("custom sampler border color".into()));
        };
        let min = parameters[0];
        if min > 5 || parameters[1] > 1 || parameters[5] > 1 || !(1..=8).contains(&parameters[6]) {
            return Err(Error::Argument);
        }
        let spec = v::SamplerCreateInfo::default()
            .min_filter(if min & 1 != 0 {
                v::Filter::LINEAR
            } else {
                v::Filter::NEAREST
            })
            .mag_filter(if parameters[1] == 1 {
                v::Filter::LINEAR
            } else {
                v::Filter::NEAREST
            })
            .mipmap_mode(if min >= 4 {
                v::SamplerMipmapMode::LINEAR
            } else {
                v::SamplerMipmapMode::NEAREST
            })
            .address_mode_u(wrap(parameters[2])?)
            .address_mode_v(wrap(parameters[3])?)
            .address_mode_w(wrap(parameters[4])?)
            .mip_lod_bias(f(16))
            .min_lod(f(8))
            .max_lod(if min < 2 { 0. } else { f(12) })
            .anisotropy_enable(f(20) > 1.)
            .max_anisotropy(f(20).max(1.))
            .compare_enable(parameters[5] != 0)
            .compare_op(v::CompareOp::from_raw(i32::from(parameters[6]) - 1))
            .border_color(border);
        let id = self.id()?;
        self.gpu
            .create_sampler(id, &spec)
            .map_err(Error::Renderer)?;
        self.images.sampler_ids.insert(parameters, id);
        Ok(id)
    }
}
