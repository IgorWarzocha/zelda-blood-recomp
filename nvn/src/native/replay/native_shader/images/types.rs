//! NVIDIA instruction dimensions and actual Vulkan view classes stay distinct.
use super::*;

pub(super) fn candidate(
    usage: &n::ImageUse,
    texture: &crate::native::texture::Texture,
    attached: AttachedTexture,
) -> Result<Option<n::ImageBinding>, Error> {
    let target = attached
        .view
        .filter(|view| view.set_target)
        .map_or(texture.desc.target, |view| u32::from(view.target));
    let (shape, arrayed, multisampled) = match target {
        0 => (n::ImageShape::D1, false, false),
        3 => (n::ImageShape::D1, true, false),
        10 => (n::ImageShape::Buffer, false, false),
        1 | 7 => (n::ImageShape::D2, false, false),
        4 => (n::ImageShape::D2, true, false),
        5 => (n::ImageShape::D2, false, true),
        6 => (n::ImageShape::D2, true, true),
        2 => (n::ImageShape::D3, false, false),
        8 => (n::ImageShape::Cube, false, false),
        9 => (n::ImageShape::Cube, true, false),
        _ => return Err(Error::Unsupported(format!("native image target {target}"))),
    };
    if !dimension_matches(usage, shape, arrayed)? {
        return Ok(None);
    }
    let format = attached
        .view
        .filter(|view| view.set_format)
        .map_or(texture.desc.format, |view| u32::from(view.format));
    let info = crate::native::texture_layout::format_info(format)
        .map_err(|error| Error::Unsupported(format!("native image format {error:?}")))?;
    let stencil = attached
        .view
        .is_some_and(|view| view.set_depth_stencil_mode && view.depth_stencil_mode == 1);
    let format = if stencil {
        v::Format::S8_UINT
    } else {
        info.format
    };
    let component = match crate::native::replay::answers::sampled_class(format) {
        shader::TEX_SAMPLE_UINT => n::Scalar::Uint,
        shader::TEX_SAMPLE_SINT => n::Scalar::Sint,
        _ => n::Scalar::Float,
    };
    Ok(Some(n::ImageBinding {
        binding: 0,
        count: 0,
        kind: usage.kind,
        shape,
        component,
        arrayed,
        multisampled,
        depth: info.depth && !stencil,
        format: format.as_raw() as u32,
        access: usage.access,
        instructions: Vec::new(),
        texel_swizzle: if shape == n::ImageShape::Buffer {
            texel_swizzle(info, texture.swizzle, attached.view)?
        } else {
            [2, 3, 4, 5]
        },
    }))
}

pub(super) fn dimension(dim: u8) -> Result<(n::ImageShape, bool), Error> {
    Ok(match dim {
        0 => (n::ImageShape::D1, false),
        1 => (n::ImageShape::D2, false),
        2 => (n::ImageShape::D3, false),
        3 => (n::ImageShape::Cube, false),
        4 => (n::ImageShape::D1, true),
        5 => (n::ImageShape::D2, true),
        6 => (n::ImageShape::Buffer, false),
        7 => (n::ImageShape::Cube, true),
        _ => return Err(Error::Unsupported(format!("native image dimension {dim}"))),
    })
}

pub(super) fn dimension_matches(
    usage: &n::ImageUse,
    shape: n::ImageShape,
    arrayed: bool,
) -> Result<bool, Error> {
    // TXQ has no TEX dimension operand. Query the registered TIC's real type;
    // interpreting its reserved bits as D1 removes valid 2D/3D/buffer entries.
    if usage.dimension_hint().is_none() {
        return Ok(true);
    }
    if usage.kind == n::ImageKind::Storage {
        return Ok(matches!(
            (usage.dimension, shape, arrayed),
            (0, n::ImageShape::Buffer, false)
                | (1, n::ImageShape::D1, false)
                | (3, n::ImageShape::D2, false)
                | (4, n::ImageShape::D2, true)
                | (5, n::ImageShape::D3, false)
        ));
    }
    // Native TLD 1D addressing also names buffer TICs. The TIC's actual type
    // decides DimBuffer; ordinary sampling never fabricates a buffer sampler.
    if matches!(usage.opcode, 0xb66 | 0xf66 | 0x367)
        && usage.dimension == 0
        && shape == n::ImageShape::Buffer
    {
        return Ok(!arrayed);
    }
    let expected = dimension(usage.dimension)?;
    Ok((shape, arrayed) == expected)
}

pub(super) fn consumes_sampler(opcode: u32) -> bool {
    !matches!(opcode, 0xb66 | 0xf66 | 0x367 | 0xb6f | 0x370)
}

pub(super) fn texel_swizzle(
    info: crate::native::texture_layout::FormatInfo,
    defaults: [u8; 4],
    view: Option<crate::record::TextureView>,
) -> Result<[u8; 4], Error> {
    let mut base = [2, 3, 4, 5];
    for (index, swizzle) in info.swizzle.iter().enumerate() {
        base[index] = match *swizzle {
            v::ComponentSwizzle::IDENTITY => index as u8 + 2,
            v::ComponentSwizzle::ZERO => 0,
            v::ComponentSwizzle::ONE => 1,
            v::ComponentSwizzle::R => 2,
            v::ComponentSwizzle::G => 3,
            v::ComponentSwizzle::B => 4,
            v::ComponentSwizzle::A => 5,
            _ => return Err(Error::Argument),
        };
    }
    if info.alpha_one || info.expand_rgb {
        base[3] = 1;
    }
    let selectors = view
        .filter(|view| view.set_swizzle)
        .map_or(defaults, |view| view.swizzle);
    let mut out = [0; 4];
    for (out, selector) in out.iter_mut().zip(selectors) {
        *out = match selector {
            0 | 1 => selector,
            2..=5 => base[usize::from(selector - 2)],
            _ => return Err(Error::Argument),
        };
    }
    Ok(out)
}
