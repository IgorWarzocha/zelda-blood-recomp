//! The original qualified tone/composite, run on a private full canvas.
use super::{BootFault, fault};
use nvn::{
    DescriptorMaterial, DescriptorValue, Device, Draw, ShaderPacket, Surface, TextureInfo,
    TextureView, TextureViewInfo, abi as vk, scene::SceneFrame,
};

pub(super) struct Composite {
    pub draw: Draw,
    pub shaders: ShaderPacket,
    pub original_target: Surface,
    pub private_target: Surface,
}

#[derive(Default)]
pub(super) struct Cache {
    targets: Option<Targets>,
    descriptors: Option<Descriptors>,
}

struct Targets {
    key: TargetKey,
    colors: nvn::ColorTargets,
    depth: Option<TextureView>,
    stencil: Option<TextureView>,
}

struct Descriptors {
    hdr: u64,
    original: [Option<DescriptorMaterial>; 8],
    promoted: [Option<DescriptorMaterial>; 8],
}

#[derive(PartialEq)]
struct TargetKey {
    color: Shape,
    depth: Option<Shape>,
    stencil: Option<Shape>,
    shared: bool,
}

#[derive(PartialEq)]
struct Shape {
    format: vk::Format,
    kind: vk::ImageViewType,
    aspects: vk::ImageAspectFlags,
    levels: std::ops::Range<u32>,
    layers: std::ops::Range<u32>,
    swizzle: [vk::ComponentSwizzle; 4],
    usage: vk::ImageUsageFlags,
}

impl Shape {
    fn of(view: &TextureView) -> Self {
        let i = view.info();
        Self {
            format: i.format,
            kind: i.kind,
            aspects: i.aspects,
            levels: i.levels.clone(),
            layers: i.layers.clone(),
            swizzle: i.swizzle,
            usage: i.usage,
        }
    }
}

/// Proven by the effective fixed state and installed shader programs, not
/// inferred from attachment presence or a convenient viewport.
#[derive(Clone, Copy)]
pub(crate) struct Effects {
    depth_or_stencil: bool,
    color_reads_destination: bool,
    shader_writes: bool,
}

impl Effects {
    /// Store this with the installed original PSO. The command owner already
    /// decoded guest fixed state and compiled actual stage effects here.
    pub(crate) fn from_pipeline(
        recipe: &nvn::graphics::GraphicsRecipe<'_>,
        shader_writes: bool,
    ) -> Self {
        let rgb =
            vk::ColorComponentFlags::R | vk::ColorComponentFlags::G | vk::ColorComponentFlags::B;
        Self {
            depth_or_stencil: recipe.depth.test
                || recipe.depth.write
                || recipe.depth.stencil
                || recipe.depth_bounds.is_some(),
            color_reads_destination: recipe.logic_op.is_some()
                || recipe.colors.iter().any(|state| {
                    state.blend.blend_enable != 0 || !state.blend.color_write_mask.contains(rgb)
                }),
            shader_writes,
        }
    }
}

pub(super) fn plan(
    cache: &mut Cache,
    device: &mut Device,
    frame: &SceneFrame,
    draw: &Draw,
    shader: &ShaderPacket,
    effects: Effects,
) -> Result<Composite, BootFault> {
    let input = frame.input_extent();
    let output = frame.output_extent();
    let extent = |[width, height]: [u32; 2]| vk::Extent2D { width, height };
    let rectangular = |size| vk::Rect2D {
        offset: vk::Offset2D::default(),
        extent: extent(size),
    };
    let [Some(original)] = &*draw.colors else {
        return Err(fault(
            "FSR original tone/composite does not have one color target",
        ));
    };
    if effects.depth_or_stencil
        || effects.color_reads_destination
        || effects.shader_writes
        || shader.uses.iter().any(|item| item.write)
    {
        return Err(fault(
            "FSR companion would drop original destination, depth or shader effects",
        ));
    }
    let vp = draw.viewport;
    let flipped = vp.height < 0.0;
    let [w, h] = input.map(|n| n as f32);
    if draw.area != rectangular(input)
        || draw.scissor != rectangular(input)
        || vp.x != 0.0
        || vp.width != w
        || if flipped {
            vp.y != h || vp.height != -h
        } else {
            vp.y != 0.0 || vp.height != h
        }
    {
        return Err(fault(
            "FSR original composite does not cover its complete scene domain",
        ));
    }
    if original.info().format != vk::Format::B10G11R11_UFLOAT_PACK32
        || original.surface().identity() == frame.hdr_identity()
    {
        return Err(fault(
            "FSR tone/composite target is not distinct linear HDR",
        ));
    }
    let hdr = frame.hdr_identity();
    let materials = if let Some(known) = &cache.descriptors
        && known.hdr == hdr
        && known
            .original
            .iter()
            .flatten()
            .map(DescriptorMaterial::identity)
            .eq(shader
                .materials
                .iter()
                .flatten()
                .map(DescriptorMaterial::identity))
    {
        known.promoted.clone()
    } else {
        let promoted = replace_descriptors(&shader.materials, frame)?;
        cache.descriptors = Some(Descriptors {
            hdr,
            original: shader.materials.clone(),
            promoted: promoted.clone(),
        });
        promoted
    };
    let shape =
        TargetKey {
            color: Shape::of(original),
            depth: draw.depth.as_ref().map(Shape::of),
            stencil: draw.stencil.as_ref().map(Shape::of),
            shared: draw.depth.as_ref().zip(draw.stencil.as_ref()).is_some_and(
                |(depth, stencil)| depth.surface().identity() == stencil.surface().identity(),
            ),
        };
    if cache
        .targets
        .as_ref()
        .is_none_or(|known| known.key != shape)
    {
        cache.targets = Some(make_targets(device, shape, original, draw, output)?);
    }
    let targets = cache.targets.as_ref().expect("qualified companion targets");
    let mut promoted = draw.clone();
    promoted.colors = targets.colors.clone();
    promoted.depth = targets.depth.clone();
    promoted.stencil = targets.stencil.clone();
    promoted.area = rectangular(output);
    promoted.scissor = promoted.area;
    promoted.viewport = vk::Viewport {
        y: if flipped { output[1] as f32 } else { 0.0 },
        width: output[0] as f32,
        height: (output[1] as f32).copysign(vp.height),
        ..vp
    };
    let mut shaders = shader.clone();
    shaders.materials = materials;
    shaders.qualifiers = Default::default();
    let private_target = targets.colors[0].as_ref().unwrap().surface().clone();
    Ok(Composite {
        draw: promoted,
        shaders,
        original_target: original.surface().clone(),
        private_target,
    })
}

fn replace_descriptors(
    original: &[Option<DescriptorMaterial>; 8],
    frame: &SceneFrame,
) -> Result<[Option<DescriptorMaterial>; 8], BootFault> {
    let mut replaced = false;
    let mut materials = original.clone();
    for stage in materials.iter_mut().flatten() {
        if let Some(replacement) = replace_stage(stage, frame)? {
            replaced = true;
            *stage = replacement;
        }
    }
    if !replaced {
        return Err(fault(
            "FSR original composite does not sample the captured HDR allocation",
        ));
    }
    Ok(materials)
}

fn replace_stage(
    original: &DescriptorMaterial,
    frame: &SceneFrame,
) -> Result<Option<DescriptorMaterial>, BootFault> {
    let checks = [
        vk::ComponentSwizzle::R,
        vk::ComponentSwizzle::G,
        vk::ComponentSwizzle::B,
    ];
    let replacement = frame.sampled_output();
    let mut edited = None;
    let entries = original.descriptors();
    for (index, entry) in entries.iter().enumerate() {
        if entry.write {
            return Err(fault("FSR composite has an original shader image writer"));
        }
        let selected = match &entry.value {
            DescriptorValue::Texture(image) | DescriptorValue::Combined(image, _) => image,
            _ => continue,
        };
        if selected.surface().identity() != frame.hdr_identity() {
            continue;
        }
        let info = selected.info();
        let [r, g, b, a] = info.swizzle;
        if info.format != vk::Format::B10G11R11_UFLOAT_PACK32
            || info.kind != vk::ImageViewType::TYPE_2D
            || info.aspects != vk::ImageAspectFlags::COLOR
            || info.levels != (0..1)
            || info.layers != (0..1)
            || !info.usage.contains(vk::ImageUsageFlags::SAMPLED)
            || !matches!(
                a,
                vk::ComponentSwizzle::IDENTITY
                    | vk::ComponentSwizzle::ONE
                    | vk::ComponentSwizzle::A
            )
            || ![r, g, b].into_iter().zip(checks).all(|(value, channel)| {
                matches!(value, vk::ComponentSwizzle::IDENTITY) || value == channel
            })
        {
            return Err(fault(
                "FSR composite reads a different HDR view of the origin allocation",
            ));
        }
        let updated = &mut edited.get_or_insert_with(|| entries.to_vec())[index];
        let (DescriptorValue::Texture(view) | DescriptorValue::Combined(view, _)) =
            &mut updated.value
        else {
            unreachable!("replacement retains descriptor kind");
        };
        *view = replacement.clone();
    }
    edited
        .map(|rows| original.with_replaced_descriptors(rows).map_err(fault))
        .transpose()
}

fn make_targets(
    device: &mut Device,
    key: TargetKey,
    original: &TextureView,
    draw: &Draw,
    output: [u32; 2],
) -> Result<Targets, BootFault> {
    let (_, image) = private_view(
        device,
        original.info(),
        output,
        vk::ImageUsageFlags::COLOR_ATTACHMENT | vk::ImageUsageFlags::SAMPLED,
    )?;
    // Disabled depth/stencil effects don't make the PSO formats absent.
    // Bind extent-compatible scratch, never the original low-res attachment.
    let depth_stencil_usage = vk::ImageUsageFlags::DEPTH_STENCIL_ATTACHMENT;
    let (depth, stencil) = match (&draw.depth, &draw.stencil) {
        (Some(depth), Some(stencil)) if key.shared => {
            let (same, a) = private_view(device, depth.info(), output, depth_stencil_usage)?;
            let b = device
                .texture_view(&same, stencil.info().clone())
                .map_err(fault)?;
            (Some(a), Some(b))
        }
        (depth, stencil) => {
            let mut make = |view: &TextureView| {
                private_view(device, view.info(), output, depth_stencil_usage).map(|(_, v)| v)
            };
            (
                depth.as_ref().map(&mut make).transpose()?,
                stencil.as_ref().map(make).transpose()?,
            )
        }
    };
    Ok(Targets {
        key,
        colors: nvn::ColorTargets::new(vec![Some(image)]),
        depth,
        stencil,
    })
}

fn private_view(
    device: &mut Device,
    info: &TextureViewInfo,
    [width, height]: [u32; 2],
    usage: vk::ImageUsageFlags,
) -> Result<(Surface, TextureView), BootFault> {
    if info.kind != vk::ImageViewType::TYPE_2D || info.layers != (0..1) || info.levels != (0..1) {
        return Err(fault("FSR companion requires whole 2D attachment views"));
    }
    let target = device
        .create_texture(TextureInfo {
            format: info.format,
            kind: vk::ImageType::TYPE_2D,
            extent: [width, height, 1],
            levels: 1,
            layers: 1,
            samples: 1,
            usage,
            flags: vk::ImageCreateFlags::empty(),
        })
        .map_err(fault)?;
    let image = device.texture_view(&target, info.clone()).map_err(fault)?;
    Ok((target, image))
}
