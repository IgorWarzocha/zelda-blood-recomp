//! Preserve the original sampled channel contract on the raw-HDR sidecar.
use super::*;
use std::collections::HashMap;
use vk::graphics as g;

impl Executor {
    pub(super) fn scene_hdr_components(
        &self,
        attached: AttachedTexture,
        view: u64,
    ) -> Result<v::ComponentMapping, Error> {
        let specification = self.texture_view_specification(attached, view)?;
        if specification.format != v::Format::B10G11R11_UFLOAT_PACK32
            || specification.usage != v::ImageUsageFlags::SAMPLED
        {
            return Err(Error::Argument);
        }
        let identity = [
            v::ComponentSwizzle::R,
            v::ComponentSwizzle::G,
            v::ComponentSwizzle::B,
            v::ComponentSwizzle::A,
        ];
        let mapping = specification.components;
        let channels = [mapping.r, mapping.g, mapping.b, mapping.a];
        let channels: [_; 4] = std::array::from_fn(|index| {
            let selected = if channels[index] == v::ComponentSwizzle::IDENTITY {
                identity[index]
            } else {
                channels[index]
            };
            // B10G11R11 has no alpha channel. Selecting A from any output
            // component must still yield one, not the FSR image's stored alpha.
            if selected == v::ComponentSwizzle::A {
                v::ComponentSwizzle::ONE
            } else {
                selected
            }
        });
        Ok(v::ComponentMapping {
            r: channels[0],
            g: channels[1],
            b: channels[2],
            a: channels[3],
        })
    }

    pub(super) fn scene_output_views(
        &mut self,
        originals: HashMap<u64, v::ComponentMapping>,
    ) -> Result<(), Error> {
        let output = self.scene.resolved.as_ref().ok_or(Error::Argument)?.output;
        for (original, components) in originals {
            if self
                .scene
                .resolved
                .as_ref()
                .unwrap()
                .views
                .contains_key(&original)
            {
                continue;
            }
            let view = self.id()?;
            self.gpu
                .create_texture_view(
                    view,
                    output.image,
                    &g::TextureView {
                        format: v::Format::R16G16B16A16_SFLOAT,
                        kind: v::ImageViewType::TYPE_2D,
                        aspect: v::ImageAspectFlags::COLOR,
                        base_level: 0,
                        levels: 1,
                        base_layer: 0,
                        layers: 1,
                        components,
                        usage: v::ImageUsageFlags::SAMPLED,
                    },
                )
                .map_err(Error::Renderer)?;
            self.scene
                .resolved
                .as_mut()
                .unwrap()
                .views
                .insert(original, view);
        }
        Ok(())
    }
}
