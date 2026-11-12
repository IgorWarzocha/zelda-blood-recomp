use super::super::descriptors::nvn_stage;
use super::super::images::ResolvedImage;
use super::{Context, Display, Error, Executor, Formatter, Issues, Runtime};
use crate::native::{descriptor_slot::Value, texture_layout as layout};
use crate::record::AttachedTexture;

impl Executor {
    pub(super) fn preflight_images(
        &mut self,
        runtime: &Runtime,
        shader: &shader::TranslatedShader,
        issues: &mut Issues,
    ) {
        let stage = nvn_stage(shader.stage);
        for (resources, image) in [(&shader.textures, false), (&shader.images, true)] {
            for resource in resources {
                let context = Context(|f: &mut Formatter<'_>| {
                    write!(
                        f,
                        "stage={:?} key={:?} {} set={} binding={} slot={}",
                        shader.stage,
                        shader.cache_key,
                        if image { "image" } else { "texture" },
                        resource.set,
                        resource.binding,
                        resource.slot
                    )
                });
                if resource.native_table == 1 && !image {
                    issues.check(&context, self.prepare_bindless(runtime, shader, resource));
                    continue;
                }
                if resource.native_table != 0 || !resource.native_word_code.is_empty() {
                    issues.push(format!("{context}: unsupported native image table ABI"));
                    continue;
                }
                for element in 0..resource.count.max(1) {
                    let context =
                        Context(|f: &mut Formatter<'_>| write!(f, "{context} element={element}"));
                    // Resolve the texture with the execution resolver, independently
                    // of the sampler: either registration can be invalid on its own.
                    let mut texture_resource = resource.clone();
                    texture_resource.separate = true;
                    match issues.check(
                        &context,
                        self.resolved_image(runtime, shader, &texture_resource, element, image),
                    ) {
                        Some(ResolvedImage::Registered(attached, _)) => {
                            self.preflight_texture(runtime, attached, image, &context, issues);
                        }
                        // Capability and exact zero-handle/empty-descriptor
                        // proof already came from the execution resolver.
                        Some(ResolvedImage::Null) => continue,
                        None => {}
                    }
                    if image
                        || resource.separate
                        || resource.sampler_type & 0xff == 2
                        || self.sampler_is_unused(shader, resource)
                    {
                        continue;
                    }
                    let sampler = (|| {
                        let slot = usize::try_from(resource.slot)
                            .map_err(|_| Error::Argument)?
                            .checked_add(usize::from(element))
                            .ok_or(Error::Argument)?;
                        let handle = *self.images.textures[stage]
                            .get(slot)
                            .ok_or(Error::Argument)?;
                        let index = ((handle >> 20) & 0xfff) as u32;
                        let pool = self
                            .images
                            .sampler_pool
                            .ok_or_else(|| Error::Unsupported("no sampler pool bound".into()))?;
                        let key = runtime.descriptor_key(pool, index)?;
                        match runtime.descriptors.get(&key).map(|r| r.value) {
                            Some(Value::Sampler(parameters)) => Ok(parameters),
                            _ => Err(runtime.descriptor_missing("sampler", pool, index)),
                        }
                    })();
                    let sampler_context =
                        Context(|f: &mut Formatter<'_>| write!(f, "{context} sampler"));
                    if let Some(parameters) = issues.check(&sampler_context, sampler) {
                        sampler_parameters(parameters, &context, issues);
                    }
                }
            }
        }
    }

    fn preflight_texture(
        &self,
        runtime: &Runtime,
        attached: AttachedTexture,
        storage: bool,
        context: &impl Display,
        issues: &mut Issues,
    ) {
        let serial = attached.serial.value();
        let Some(texture) = issues.check(
            context,
            runtime.textures.get(&serial).ok_or(Error::Object(serial)),
        ) else {
            return;
        };
        let desc = texture.desc;
        if desc.samples > 1 || desc.target == 10 {
            issues.push(format!("{context}: multisample/buffer texture"));
        }
        if !matches!(desc.target, 0..=4 | 7..=9) {
            issues.push(format!(
                "{context}: unsupported texture target {}",
                desc.target
            ));
        }
        if let Some(info) = issues.check(
            context,
            layout::format_info(desc.format)
                .map_err(|e| Error::Unsupported(format!("texture format: {e:?}"))),
        ) {
            if storage
                && (info.block.width != 1 || info.block.height != 1 || info.depth || info.stencil)
            {
                issues.push(format!("{context}: storage view format"));
            }
            if info.depth
                && info.stencil
                && attached
                    .view
                    .is_some_and(|v| v.set_depth_stencil_mode && v.depth_stencil_mode > 1)
            {
                issues.push(format!("{context}: invalid depth/stencil view mode"));
            }
        }
        if let Some(geometry) = issues.check(
            context,
            layout::layout(&desc).map_err(|e| Error::Unsupported(format!("texture layout: {e:?}"))),
        ) {
            issues.check(context, runtime.gpu_spans(texture.storage, geometry.size));
            if let Some(view) = attached.view {
                if view.set_levels
                    && (view.levels == 0
                        || u32::from(view.base_level) + u32::from(view.levels) > desc.level_count())
                {
                    issues.push(format!("{context}: texture view mip range"));
                }
                if view.set_layers
                    && (view.layers == 0
                        || u32::from(view.min_layer) + u32::from(view.layers) > geometry.layers)
                {
                    issues.push(format!("{context}: texture view layer range"));
                }
            }
        }
        if let Some(view) = attached.view {
            if view.set_target && !matches!(view.target, 0..=4 | 7..=9) {
                issues.push(format!(
                    "{context}: unsupported texture view target {}",
                    view.target
                ));
            }
            if view.set_format {
                issues.check(
                    context,
                    layout::format_info(u32::from(view.format))
                        .map_err(|e| Error::Unsupported(format!("texture view format: {e:?}"))),
                );
                if (0x79..=0x94).contains(&desc.format) && u32::from(view.format) != desc.format {
                    issues.push(format!("{context}: ASTC reinterpretation view"));
                }
            }
        }
        if !storage {
            let selectors = attached
                .view
                .filter(|v| v.set_swizzle)
                .map_or(texture.swizzle, |v| v.swizzle);
            if selectors.iter().any(|&v| v > 5) {
                issues.push(format!("{context}: texture component selector"));
            }
        }
    }
}

fn sampler_parameters(parameters: [u8; 44], context: &impl Display, issues: &mut Issues) {
    if parameters[7] != 0 {
        issues.push(format!("{context}: sampler min/max reduction"));
    }
    for (axis, mode) in parameters[2..5].iter().enumerate() {
        if !matches!(mode, 1 | 3 | 5 | 6 | 7) {
            issues.push(format!("{context}: sampler wrap axis={axis} mode={mode}"));
        }
    }
    if parameters[0] > 5
        || parameters[1] > 1
        || parameters[5] > 1
        || !(1..=8).contains(&parameters[6])
    {
        issues.push(format!(
            "{context}: invalid sampler filter/compare parameters"
        ));
    }
    let f = |at| f32::from_le_bytes(parameters[at..at + 4].try_into().unwrap());
    let border = [f(24), f(28), f(32), f(36)];
    if border != [0.; 4] && border != [0., 0., 0., 1.] && border != [1.; 4] {
        issues.push(format!("{context}: custom sampler border color"));
    }
}
