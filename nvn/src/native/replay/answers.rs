use super::{Error, Executor, Runtime};
use crate::native::texture_layout;
use vk::graphics::api as v;

impl Executor {
    pub(super) fn texture_answers(
        &self,
        runtime: &Runtime,
        answers: &mut shader::Answers,
        stage: usize,
    ) -> Result<(), Error> {
        if stage >= 8 {
            return Err(Error::Argument);
        }
        let Some(pool) = self.images.texture_pool else {
            return Ok(());
        };
        for slot in 0..32 {
            for (handle, image) in [
                (self.images.textures[stage][slot], false),
                (self.images.images[stage][slot], true),
            ] {
                if handle == 0 {
                    continue;
                }
                let id = (handle & 0xfffff) as u32;
                if id >= pool.count {
                    continue;
                }
                let Some(attached) = runtime.texture_descriptor(pool, id)? else {
                    continue;
                };
                let texture = runtime
                    .textures
                    .get(&attached.serial.value())
                    .ok_or(Error::Object(attached.serial.value()))?;
                let target = attached
                    .view
                    .filter(|view| view.set_target)
                    .map_or(texture.desc.target, |view| u32::from(view.target));
                let shape = match target {
                    0 => 1,
                    3 => 2,
                    10 => 3,
                    1 | 7 => 4,
                    4 => 5,
                    5 => 6,
                    6 => 7,
                    2 => 8,
                    8 => 9,
                    9 => 10,
                    _ => return Err(Error::Unsupported("shader texture shape".into())),
                };
                let format = attached
                    .view
                    .filter(|view| view.set_format)
                    .map_or(texture.desc.format, |view| u32::from(view.format));
                let mut format = texture_layout::format_info(format)
                    .map_err(|err| Error::Unsupported(format!("shader texture format {err:?}")))?
                    .format;
                if attached
                    .view
                    .is_some_and(|view| view.set_depth_stencil_mode && view.depth_stencil_mode == 1)
                {
                    format = v::Format::S8_UINT;
                }
                if image {
                    answers.img_type[slot] = shape;
                    answers.img_format[slot] = image_format(format);
                } else {
                    let sample = match format {
                        v::Format::R8_UINT
                        | v::Format::R8G8_UINT
                        | v::Format::R8G8B8A8_UINT
                        | v::Format::R16_UINT
                        | v::Format::R16G16_UINT
                        | v::Format::R16G16B16A16_UINT
                        | v::Format::R32_UINT
                        | v::Format::R32G32_UINT
                        | v::Format::R32G32B32A32_UINT
                        | v::Format::A2B10G10R10_UINT_PACK32 => shader::TEX_SAMPLE_UINT,
                        v::Format::R8_SINT
                        | v::Format::R8G8_SINT
                        | v::Format::R8G8B8A8_SINT
                        | v::Format::R16_SINT
                        | v::Format::R16G16_SINT
                        | v::Format::R16G16B16A16_SINT
                        | v::Format::R32_SINT
                        | v::Format::R32G32_SINT
                        | v::Format::R32G32B32A32_SINT
                        | v::Format::A2B10G10R10_SINT_PACK32 => shader::TEX_SAMPLE_SINT,
                        _ => 0,
                    };
                    answers.tex[slot] = shader::TextureAnswer::try_from(shape | sample)
                        .map_err(|_| Error::Argument)?;
                }
            }
        }
        Ok(())
    }
}

fn image_format(format: v::Format) -> u8 {
    use v::Format as F;
    let formats = [
        F::UNDEFINED,
        F::R8_UNORM,
        F::R8_SNORM,
        F::R8_UINT,
        F::R8_SINT,
        F::R16_SFLOAT,
        F::R16_UNORM,
        F::R16_SNORM,
        F::R16_UINT,
        F::R16_SINT,
        F::R32_SFLOAT,
        F::R32_UINT,
        F::R32_SINT,
        F::R8G8_UNORM,
        F::R8G8_SNORM,
        F::R8G8_UINT,
        F::R8G8_SINT,
        F::R16G16_SFLOAT,
        F::R16G16_UNORM,
        F::R16G16_SNORM,
        F::R16G16_UINT,
        F::R16G16_SINT,
        F::R32G32_SFLOAT,
        F::R32G32_UINT,
        F::R32G32_SINT,
        F::R8G8B8A8_UNORM,
        F::R8G8B8A8_SNORM,
        F::R8G8B8A8_UINT,
        F::R8G8B8A8_SINT,
        F::R16G16B16A16_SFLOAT,
        F::R16G16B16A16_UNORM,
        F::R16G16B16A16_SNORM,
        F::R16G16B16A16_UINT,
        F::R16G16B16A16_SINT,
        F::R32G32B32A32_SFLOAT,
        F::R32G32B32A32_UINT,
        F::R32G32B32A32_SINT,
        F::A2B10G10R10_UNORM_PACK32,
        F::A2B10G10R10_UINT_PACK32,
        F::B10G11R11_UFLOAT_PACK32,
    ];
    formats.iter().position(|&item| item == format).unwrap_or(0) as u8
}
