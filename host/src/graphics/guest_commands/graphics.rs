//! NVN's fixed and dynamic graphics settings are command-list state, not
//! driver commands. Keep only each final override across list boundaries.
use super::{BootFault, Call, count, fault};
use crate::graphics::guest_memory::{Resources, TextureBinding};
use crate::graphics::guest_shaders::Range;
use std::sync::{Arc, OnceLock};

mod read;
pub(super) use read::GraphicsRead;
pub(super) mod shading_rate;
use shading_rate::RateImage;

pub(super) struct Targets {
    pub colors: Box<[Option<TextureBinding>]>,
    pub depth: Option<TextureBinding>,
    pub native: OnceLock<Arc<super::attachments::Attachments>>,
}

#[derive(Clone, Copy, Default, PartialEq)]
pub(super) struct Stream {
    pub stride: u32,
    pub divisor: u32,
}

#[derive(Clone, Default)]
pub(super) struct Graphics {
    pub targets: Option<Arc<Targets>>,
    pub viewport: Option<[f32; 4]>,
    pub scissor: Option<[i32; 4]>,
    pub depth_range: Option<[f32; 2]>,
    pub depth_bounds: Option<Option<[u32; 2]>>,
    pub rate_image: Option<Option<RateImage>>,
    pub rate_viewport: Option<bool>,
    pub palettes: [Option<u64>; 16],
    pub render_enable: Option<bool>,
    pub condition: Option<Option<super::predicate::Condition>>,
    pub raster_discard: Option<bool>,
    pub depth_clamp: Option<bool>,
    pub restart: Option<Option<u32>>,
    pub geometry_mode: Option<u32>,
    pub blend: [Option<u64>; 8],
    pub color: Option<u32>,
    pub channel_mask: Option<u32>,
    pub polygon: Option<u32>,
    pub depth: Option<u64>,
    pub alpha_to_coverage: Option<bool>,
    pub blend_color: Option<[f32; 4]>,
    pub sample_mask: Option<u32>,
    pub stencil: [[Option<u32>; 3]; 2],
    pub alpha_ref: Option<f32>,
    pub line_width: Option<f32>,
    pub point_size: Option<f32>,
    pub patch_size: Option<u32>,
    pub depth_bias: Option<[f32; 3]>,
    pub attributes: Option<[u32; 16]>,
    pub streams: Option<[Stream; 16]>,
    pub vertices: [Option<Range>; 16],
}

impl Graphics {
    pub fn covers(&self, patch: &Self) -> bool {
        let target = patch.targets.as_ref().is_none_or(|target| {
            self.targets
                .as_ref()
                .is_some_and(|old| Arc::ptr_eq(old, target))
        });
        macro_rules! field {
            ($($name:ident),*) => { $( (patch.$name.is_none() || patch.$name == self.$name) && )* true };
        }
        target
            && field!(
                viewport,
                scissor,
                depth_range,
                depth_bounds,
                rate_image,
                rate_viewport,
                render_enable,
                condition,
                raster_discard,
                depth_clamp,
                restart,
                geometry_mode,
                color,
                channel_mask,
                polygon,
                depth,
                alpha_to_coverage,
                blend_color,
                sample_mask,
                alpha_ref,
                line_width,
                point_size,
                patch_size,
                depth_bias,
                attributes,
                streams
            )
            && covered(&self.blend, &patch.blend)
            && covered(&self.palettes, &patch.palettes)
            && covered(&self.vertices, &patch.vertices)
            && self
                .stencil
                .iter()
                .zip(&patch.stencil)
                .all(|(old, patch)| covered(old, patch))
    }

    pub fn merge(&mut self, next: &Self) {
        macro_rules! options {
            ($($field:ident),* $(,)?) => {
                $(if let Some(value) = &next.$field { self.$field = Some(value.clone()); })*
            };
        }
        options!(
            targets,
            viewport,
            scissor,
            depth_range,
            depth_bounds,
            rate_image,
            rate_viewport,
            render_enable,
            condition,
            raster_discard,
            depth_clamp,
            restart,
            geometry_mode,
            color,
            channel_mask,
            polygon,
            depth,
            alpha_to_coverage,
            blend_color,
            sample_mask,
            alpha_ref,
            line_width,
            point_size,
            patch_size,
            depth_bias,
            attributes,
            streams,
        );
        merge_slice(&mut self.blend, &next.blend);
        merge_slice(&mut self.palettes, &next.palettes);
        merge_slice(&mut self.vertices, &next.vertices);
        for (stencil, next) in self.stencil.iter_mut().zip(&next.stencil) {
            merge_slice(stencil, next);
        }
    }

    pub fn set_targets(&mut self, resources: &Resources, call: &Call<'_>) -> Result<(), BootFault> {
        self.targets = Some(Arc::new(targets(resources, call)?));
        Ok(())
    }

    pub fn record(&mut self, call: &Call<'_>, name: &str) -> Result<bool, BootFault> {
        let x = call.cpu.x;
        let float = |index: usize| f32::from_bits(call.cpu.v[index] as u32);
        match name {
            "nvnCommandBufferSetViewport" => {
                self.viewport = Some(
                    x[1..5]
                        .try_into()
                        .map(|a: [u64; 4]| a.map(|n| n as i32 as f32))
                        .unwrap(),
                )
            }
            "nvnCommandBufferSetViewports" => {
                if x[1] != 0 || x[2] != 1 {
                    return Err(fault("NVN multiple viewports require Vulkan multiViewport"));
                }
                self.viewport = Some(floats(call, x[3])?);
            }
            "nvnCommandBufferSetScissor" => {
                self.scissor = Some(
                    x[1..5]
                        .try_into()
                        .map(|a: [u64; 4]| a.map(|n| n as i32))
                        .unwrap(),
                )
            }
            "nvnCommandBufferSetScissors" => {
                if x[1] != 0 || x[2] != 1 {
                    return Err(fault("NVN multiple scissors require Vulkan multiViewport"));
                }
                self.scissor = Some(words(call, x[3])?.map(|n| n as i32));
            }
            "nvnCommandBufferSetDepthRange" => self.depth_range = Some([float(0), float(1)]),
            "nvnCommandBufferSetDepthRanges" => {
                if x[1] != 0 || x[2] != 1 {
                    return Err(fault(
                        "NVN multiple depth ranges require Vulkan multiViewport",
                    ));
                }
                let raw: [u8; 8] = call.read_array(x[3])?;
                self.depth_range = Some([
                    f32::from_le_bytes(raw[..4].try_into().unwrap()),
                    f32::from_le_bytes(raw[4..].try_into().unwrap()),
                ]);
            }
            "nvnCommandBufferSetRenderEnable" => {
                self.render_enable = Some(x[1] as u8 != 0);
                self.condition = Some(None);
            }
            "nvnCommandBufferSetRenderEnableConditional" => {
                self.condition = Some(Some(super::predicate::Condition::new(x[1] as u32, x[2])?));
            }
            "nvnCommandBufferSetRasterizerDiscard" => self.raster_discard = Some(x[1] as u8 != 0),
            "nvnCommandBufferSetDepthClamp" => self.depth_clamp = Some(x[1] as u8 != 0),
            "nvnCommandBufferSetShadingRatePaletteMode" => {
                self.rate_viewport = Some(x[1] as u32 == 1)
            }
            "nvnCommandBufferShadingRateImagePalette" => self.set_palette(call)?,
            "nvnCommandBufferSetDepthBounds" => {
                self.depth_bounds = Some(if x[1] as u8 != 0 {
                    let limits = [float(0), float(1)];
                    if !limits.iter().all(|x| (0.0..=1.0).contains(x)) {
                        return Err(fault("NVN depth bounds outside the enabled Vulkan range"));
                    }
                    Some(limits.map(f32::to_bits))
                } else {
                    None
                });
            }
            "nvnCommandBufferSetPrimitiveRestart" => {
                self.restart = Some((x[1] as u8 != 0).then_some(x[2] as u32))
            }
            "nvnCommandBufferSetGeometryProcessingMode" => {
                self.geometry_mode = Some(count(x[1], 2)? as u32)
            }
            "nvnCommandBufferBindBlendState" => {
                let blend = u64::from_le_bytes(call.read_array(x[1])?);
                self.blend[(blend & 7) as usize] = Some(blend);
            }
            "nvnCommandBufferBindColorState" => {
                self.color = Some(u32::from_le_bytes(call.read_array(x[1])?))
            }
            "nvnCommandBufferBindChannelMaskState" => {
                self.channel_mask = Some(u32::from_le_bytes(call.read_array(x[1])?))
            }
            "nvnCommandBufferBindPolygonState" => {
                self.polygon = Some(u32::from_le_bytes(call.read_array(x[1])?))
            }
            "nvnCommandBufferBindDepthStencilState" => {
                self.depth = Some(u64::from_le_bytes(call.read_array(x[1])?))
            }
            "nvnCommandBufferBindMultisampleState" => {
                let state: [u8; 10] = call.read_array(x[1])?;
                if state[1] > 1
                    || state[4] > 1
                    || state[5..].iter().any(|&b| b != 0)
                    || (state[2] != 0 && state[3] != 0)
                {
                    return Err(fault("unsupported NVN multisample coverage state"));
                }
                self.alpha_to_coverage = Some(state[2] != 0);
            }
            "nvnCommandBufferSetBlendColor" => self.blend_color = Some(floats(call, x[1])?),
            "nvnCommandBufferSetSampleMask" => self.sample_mask = Some(x[1] as u32),
            "nvnCommandBufferSetAlphaRef" => self.alpha_ref = Some(float(0)),
            "nvnCommandBufferSetLineWidth" => self.line_width = Some(positive(float(0))?),
            "nvnCommandBufferSetPointSize" => self.point_size = Some(positive(float(0))?),
            "nvnCommandBufferSetPatchSize" => {
                let size = count(x[1], 32)? as u32;
                if size == 0 {
                    return Err(fault("NVN tessellation patch must contain vertices"));
                }
                self.patch_size = Some(size);
            }
            "nvnCommandBufferSetPolygonOffsetClamp" => {
                self.depth_bias = Some([float(1), float(2), float(0)])
            }
            "nvnCommandBufferSetStencilValueMask"
            | "nvnCommandBufferSetStencilMask"
            | "nvnCommandBufferSetStencilRef" => {
                let faces = count(x[1], 3)?;
                if faces == 0 {
                    return Err(fault("NVN stencil setter requires a face"));
                }
                let field = match name {
                    "nvnCommandBufferSetStencilValueMask" => 0,
                    "nvnCommandBufferSetStencilMask" => 1,
                    _ => 2,
                };
                for face in 0..2 {
                    if faces & (1 << face) != 0 {
                        self.stencil[face][field] = Some(x[2] as u32);
                    }
                }
            }
            "nvnCommandBufferBindVertexAttribState" => {
                let mut attributes = [0; 16];
                let count = count(x[1], 16)?;
                if count != 0 {
                    for (word, bytes) in attributes
                        .iter_mut()
                        .zip(call.read(x[2], count * 4)?.chunks_exact(4))
                    {
                        *word = u32::from_le_bytes(bytes.try_into().unwrap());
                    }
                }
                self.attributes = Some(attributes);
            }
            "nvnCommandBufferBindVertexStreamState" => {
                let mut streams = [Stream::default(); 16];
                let count = count(x[1], 16)?;
                if count != 0 {
                    for (stream, bytes) in streams
                        .iter_mut()
                        .zip(call.read(x[2], count * 8)?.chunks_exact(8))
                    {
                        *stream = Stream {
                            stride: u32::from_le_bytes(bytes[..4].try_into().unwrap()),
                            divisor: u32::from_le_bytes(bytes[4..].try_into().unwrap()),
                        };
                    }
                }
                self.streams = Some(streams);
            }
            "nvnCommandBufferBindVertexBuffer" | "nvnCommandBufferBindVertexBuffers" => {
                let first = count(x[1], 16)?;
                if name.ends_with('s') {
                    let count = count(x[2], 16 - first)?;
                    if count != 0 {
                        for (slot, bytes) in self.vertices[first..]
                            .iter_mut()
                            .zip(call.read(x[3], count * 16)?.chunks_exact(16))
                        {
                            *slot = Some(Range {
                                address: u64::from_le_bytes(bytes[..8].try_into().unwrap()),
                                size: u64::from_le_bytes(bytes[8..].try_into().unwrap()),
                            });
                        }
                    }
                } else {
                    *self
                        .vertices
                        .get_mut(first)
                        .ok_or_else(|| fault("invalid NVN vertex buffer slot"))? = Some(Range {
                        address: x[2],
                        size: x[3],
                    });
                }
            }
            _ => return Ok(false),
        }
        Ok(true)
    }
}

fn covered<T: PartialEq>(old: &[Option<T>], patch: &[Option<T>]) -> bool {
    old.iter()
        .zip(patch)
        .all(|(old, patch)| patch.is_none() || old == patch)
}

fn targets(resources: &Resources, call: &Call<'_>) -> Result<Targets, BootFault> {
    let x = call.cpu.x;
    let count = count(x[1], 8)?;
    let addresses = pointers(call, x[2], count)?;
    let views = pointers(call, x[3], count)?;
    let colors = addresses
        .into_iter()
        .zip(views)
        .map(|(address, view)| attachment(resources, address, view))
        .collect::<Result<_, _>>()?;
    let depth = attachment(resources, x[4], x[5])?;
    Ok(Targets {
        colors,
        depth,
        native: OnceLock::new(),
    })
}

fn attachment(
    resources: &Resources,
    address: u64,
    view: u64,
) -> Result<Option<TextureBinding>, BootFault> {
    if address == 0 {
        Ok(None)
    } else {
        resources.texture(address, view).map(Some)
    }
}

fn pointers(call: &Call<'_>, address: u64, n: usize) -> Result<Vec<u64>, BootFault> {
    if address == 0 || n == 0 {
        return Ok(vec![0; n]);
    }
    Ok(call
        .read(address, n * 8)?
        .chunks_exact(8)
        .map(|ptr| u64::from_le_bytes(ptr.try_into().unwrap()))
        .collect())
}

fn merge_slice<T: Copy>(dst: &mut [Option<T>], src: &[Option<T>]) {
    for (dst, &src) in dst.iter_mut().zip(src) {
        if src.is_some() {
            *dst = src;
        }
    }
}

pub(super) fn words(call: &Call<'_>, address: u64) -> Result<[u32; 4], BootFault> {
    let bytes: [u8; 16] = call.read_array(address)?;
    Ok(std::array::from_fn(|i| {
        u32::from_le_bytes(bytes[i * 4..i * 4 + 4].try_into().unwrap())
    }))
}

pub(super) fn floats(call: &Call<'_>, address: u64) -> Result<[f32; 4], BootFault> {
    Ok(words(call, address)?.map(f32::from_bits))
}

fn positive(value: f32) -> Result<f32, BootFault> {
    if value.is_finite() && value > 0. {
        Ok(value)
    } else {
        Err(fault("invalid NVN raster width"))
    }
}
