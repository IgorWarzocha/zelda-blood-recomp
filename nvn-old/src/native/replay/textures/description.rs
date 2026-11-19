use super::*;

pub(super) fn texture_error(error: layout::Error) -> Error {
    Error::Unsupported(format!("texture storage: {error:?}"))
}
pub(super) fn shape(target: u32) -> Result<(v::ImageType, v::ImageViewType), Error> {
    Ok(match target {
        0 => (v::ImageType::TYPE_1D, v::ImageViewType::TYPE_1D),
        1 | 5 | 7 => (v::ImageType::TYPE_2D, v::ImageViewType::TYPE_2D),
        2 => (v::ImageType::TYPE_3D, v::ImageViewType::TYPE_3D),
        3 => (v::ImageType::TYPE_1D, v::ImageViewType::TYPE_1D_ARRAY),
        4 | 6 => (v::ImageType::TYPE_2D, v::ImageViewType::TYPE_2D_ARRAY),
        8 => (v::ImageType::TYPE_2D, v::ImageViewType::CUBE),
        9 => (v::ImageType::TYPE_2D, v::ImageViewType::CUBE_ARRAY),
        _ => return Err(Error::Unsupported("texture target".into())),
    })
}
pub(super) fn components(
    info: layout::FormatInfo,
    defaults: [u8; 4],
    view: Option<TextureView>,
) -> Result<v::ComponentMapping, Error> {
    let channels = [
        v::ComponentSwizzle::R,
        v::ComponentSwizzle::G,
        v::ComponentSwizzle::B,
        v::ComponentSwizzle::A,
    ];
    let mut swizzle: [v::ComponentSwizzle; 4] = std::array::from_fn(|index| {
        if info.swizzle[index] == v::ComponentSwizzle::IDENTITY {
            channels[index]
        } else {
            info.swizzle[index]
        }
    });
    if info.alpha_one || info.expand_rgb {
        swizzle[3] = v::ComponentSwizzle::ONE;
    }
    {
        let base = swizzle;
        let selectors = view
            .filter(|view| view.set_swizzle)
            .map_or(defaults, |view| view.swizzle);
        for (out, selector) in swizzle.iter_mut().zip(selectors) {
            *out = match selector {
                0 => v::ComponentSwizzle::ZERO,
                1 => v::ComponentSwizzle::ONE,
                2..=5 => base[usize::from(selector - 2)],
                _ => return Err(Error::Argument),
            };
        }
    }
    Ok(v::ComponentMapping {
        r: swizzle[0],
        g: swizzle[1],
        b: swizzle[2],
        a: swizzle[3],
    })
}
