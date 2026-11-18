use super::{Error, Executor, binding_arrays};
use crate::record::{BindHandles, DescriptorPoolRef, Operand};
use std::collections::HashMap;
use vk::graphics::api as v;
mod sampler_use;

pub(super) struct Images {
    pub(super) textures: Box<[[u64; 128]; 8]>,
    pub(super) samplers: Box<[[u64; 128]; 8]>,
    pub(super) images: Box<[[u64; 32]; 8]>,
    pub(super) texture_pool: Option<DescriptorPoolRef>,
    pub(super) sampler_pool: Option<DescriptorPoolRef>,
    pub(super) stage_packets: super::native_shader::images::StagePackets,
    sampler_ids: HashMap<[u8; 44], u64>,
    sampler_use: sampler_use::Usage,
}

impl Default for Images {
    fn default() -> Self {
        Self {
            textures: binding_arrays::filled([0; 128]),
            samplers: binding_arrays::filled([0; 128]),
            images: binding_arrays::filled([0; 32]),
            texture_pool: None,
            sampler_pool: None,
            stage_packets: Default::default(),
            sampler_ids: HashMap::new(),
            sampler_use: Default::default(),
        }
    }
}

impl Images {
    pub(super) fn bindings(&self) -> Self {
        Self {
            textures: self.textures.clone(),
            samplers: self.samplers.clone(),
            images: self.images.clone(),
            texture_pool: self.texture_pool,
            sampler_pool: self.sampler_pool,
            stage_packets: Default::default(),
            sampler_ids: HashMap::new(),
            sampler_use: Default::default(),
        }
    }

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
        let (stage, first, count) =
            crate::recording::handle_slots(binding).ok_or(Error::Argument)?;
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
        let target = array
            .get_mut(first..first.checked_add(count).ok_or(Error::Argument)?)
            .ok_or(Error::Argument)?;
        let values = &handles[..count];
        let changed = target != values;
        target.copy_from_slice(values);
        self.native_bank_bytes
            .handles_changed(stage, sampler, changed);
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
