//! NVIDIA instruction dimensions and actual Vulkan view classes stay distinct.
use super::*;

pub(super) fn immediate_bank(info: n::ProgramInfo, bank: u8, byte: u32) -> bool {
    // Launch dimensions, baseInstance and mesh parameters can be patched from
    // GPU-owned indirect arguments. They are not host-known texture handles.
    bank == 1
        || (bank == 0 && info.stage == n::Stage::Compute && byte >= 16)
        || (bank == 2 && info.stage != n::Stage::Compute)
        || (bank == 17 && info.stage != n::Stage::Geometry)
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
    if matches!(usage.opcode, 0xb6f | 0x370) {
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

pub(super) fn add(
    plan: &mut Plan,
    stage: n::Stage,
    mut spec: n::ImageBinding,
    handle: u32,
    attached: Option<AttachedTexture>,
) -> Result<(), Error> {
    let compatible = |other: &n::ImageBinding| {
        other.kind == spec.kind
            && other.shape == spec.shape
            && other.component == spec.component
            && other.arrayed == spec.arrayed
            && other.multisampled == spec.multisampled
            && other.depth == spec.depth
            && (!(spec.kind == n::ImageKind::Storage || spec.shape == n::ImageShape::Buffer)
                || other.format == spec.format)
            && other.texel_swizzle == spec.texel_swizzle
    };
    let index = if let Some(index) = plan.specializations.iter().position(compatible) {
        index
    } else {
        if plan.specializations.len() >= 255 {
            return Err(Error::Unsupported(
                "native typed image bindings exceed per-stage binding namespace".into(),
            ));
        }
        spec.binding = stage.native_index() as u32 * n::IMAGE_BINDING_STRIDE
            + plan.specializations.len() as u32;
        plan.specializations.push(spec.clone());
        plan.entries.push(Vec::new());
        plan.specializations.len() - 1
    };
    let group = &mut plan.specializations[index];
    group.access |= spec.access;
    for instruction in spec.instructions {
        if !group.instructions.contains(&instruction) {
            group.instructions.push(instruction);
        }
    }
    if !plan.entries[index].iter().any(|entry| entry.0 == handle) {
        plan.entries[index].push((handle, attached));
        group.count = u32::try_from(plan.entries[index].len()).map_err(|_| Error::Argument)?;
    }
    Ok(())
}
