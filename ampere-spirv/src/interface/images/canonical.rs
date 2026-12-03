//! Source-owned layouts for bounded runtime sampled arrays and a fixed
//! compute output.
//!
//! When `runtime_sampled_images` and `null_descriptor` are enabled on the
//! execution device, live draws align their sampled descriptor bindings to this
//! static layout so offline AOT precompilation (`shader-prep`) and live
//! execution produce identical artifact keys regardless of per-draw occupancy
//! within the selected domain.
use super::*;
use crate::Stage;
use crate::interface::{Analysis, Specialization};
use std::collections::BTreeMap;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CanonicalSampledLayout {
    pub images: Vec<ImageBinding>,
    pub sampler: Option<SamplerBinding>,
    /// Live alignment must prove the added sites cannot select existing rows.
    pub preserve_site_membership: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CanonicalSampledDomain {
    Float,
    FloatAndUint2D,
}

impl CanonicalSampledLayout {
    /// Derive the Float sampled descriptor layout from source analysis.
    /// The NDVE-shaped compute domain may also declare one fixed RGBA8 output.
    /// Its live view, type and membership are not source facts.
    pub fn for_analysis(analysis: &Analysis) -> Option<Self> {
        Self::for_domain(analysis, CanonicalSampledDomain::Float)
    }

    /// The optional graphics domain adds unsigned 2D/2D-array views at
    /// non-comparison register TEX sites. It grants no live row membership.
    pub fn for_domain(analysis: &Analysis, domain: CanonicalSampledDomain) -> Option<Self> {
        if !analysis.has_typed_images() {
            return None;
        }
        let mixed = domain == CanonicalSampledDomain::FloatAndUint2D;
        if mixed && !matches!(analysis.program.stage, Stage::Vertex | Stage::Fragment) {
            return None;
        }
        let typed = || {
            analysis.images.iter().copied().filter(|usage| {
                analysis
                    .metadata_queries
                    .binary_search(&usage.instruction)
                    .is_err()
            })
        };
        let dimension = |usage: ImageUse| {
            if matches!(
                usage.opcode,
                0xb60 | 0xf60 | 0x361 | 0xb63 | 0xf63 | 0xb69 | 0xf69 | 0x36a | 0xb6c | 0xf6c
            ) {
                usage.dimension_hint()
            } else if !mixed
                && matches!(
                    analysis.program.stage,
                    Stage::Vertex | Stage::Fragment | Stage::Compute
                )
            {
                let dimensions = &analysis.sampled_aux_dimensions;
                dimensions
                    .binary_search_by_key(&usage.instruction, |&(pc, _)| pc)
                    .ok()
                    .map(|i| dimensions[i].1)
            } else {
                None
            }
        };
        let mut uses_sampler = false;
        let mut auxiliary = false;
        let mut stores = Vec::new();
        let driver = analysis.program.driver;
        let storage_domain = analysis.program.stage == Stage::Compute
            && driver.kind == super::super::DriverKind::Compute
            && driver.images == 1
            && driver.textures == 3
            && driver.uniform_buffers == 0
            && driver.storage_buffers == 0;
        // Map (shape_ord, arrayed) -> (shape, arrayed, has_non_comparison)
        let mut dims: BTreeMap<(u8, bool), (ImageShape, bool, bool)> = BTreeMap::new();
        for usage in typed() {
            if usage.kind == ImageKind::Storage {
                if !storage_domain
                    || usage.opcode != 0xb9b
                    || usage.access != super::super::ACCESS_WRITE
                    || usage.dimension != 3
                    || usage.handle
                        != (ImageHandle::Constant {
                            bank: 0,
                            byte: driver.image_start(),
                        })
                {
                    return None;
                }
                stores.push(usage.instruction);
                continue;
            }
            if usage.kind != ImageKind::Sampled || usage.access != super::super::ACCESS_READ {
                return None;
            }
            match usage.opcode {
                0xb66 | 0xb6f => auxiliary = true,
                _ => uses_sampler = true,
            }
            let (shape, arrayed) = sampled_shape(dimension(usage)?)?;
            let key = (shape_order(shape), arrayed);
            dims.entry(key)
                .and_modify(|(_, _, non_cmp)| *non_cmp |= !usage.comparison)
                .or_insert((shape, arrayed, !usage.comparison));
        }

        let base =
            analysis.program.stage.native_index() as u32 * super::super::IMAGE_BINDING_STRIDE;
        let mut images = Vec::new();
        for (shape, arrayed, has_non_comparison) in dims.into_values() {
            let mut classes = Vec::with_capacity(3);
            if has_non_comparison {
                classes.push((Scalar::Float, false));
            }
            // Vulkan forbids 3D depth images; all other sampled shapes may bind
            // a physical depth image for both ordinary and Dref sampling.
            if shape != ImageShape::D3 {
                classes.push((Scalar::Float, true));
            }
            if mixed && shape == ImageShape::D2 && has_non_comparison {
                classes.push((Scalar::Uint, false));
            }
            for (component, depth) in classes {
                let mut binding = ImageBinding {
                    binding: base + images.len() as u32,
                    count: 1,
                    kind: ImageKind::Sampled,
                    shape,
                    component,
                    arrayed,
                    multisampled: false,
                    depth,
                    format: 0,
                    access: super::super::ACCESS_READ,
                    instructions: Vec::new(),
                    texel_swizzle: [2, 3, 4, 5],
                };
                for usage in typed() {
                    let Some((u_shape, u_arrayed)) = dimension(usage).and_then(sampled_shape)
                    else {
                        continue;
                    };
                    if u_shape == shape
                        && u_arrayed == arrayed
                        && (component != Scalar::Uint || usage.supports_canonical_uint())
                        && usage.accepts_binding(&binding)
                        && binding.instructions.last() != Some(&usage.instruction)
                    {
                        binding.instructions.push(usage.instruction);
                    }
                }
                if !binding.instructions.is_empty() {
                    if images.len() >= 255 {
                        return None;
                    }
                    images.push(binding);
                }
            }
        }
        if images.is_empty() || (mixed && !images.iter().any(|b| b.component == Scalar::Uint)) {
            return None;
        }
        let storage = !stores.is_empty();
        if storage {
            // The producer binds two ordinary D2 textures followed by one
            // storage image. Other shapes, register handles and depth
            // comparisons are not part of this independent compute domain.
            if images.len() >= 255
                || images.iter().any(|b| b.shape != ImageShape::D2 || b.arrayed)
                || typed().filter(|u| u.kind == ImageKind::Sampled).any(|u| {
                    u.comparison
                        || !matches!(u.handle, ImageHandle::Constant { bank: 0, byte }
                            if [driver.texture_start() + 8, driver.texture_start() + 16].contains(&byte))
                })
            {
                return None;
            }
            images.push(ImageBinding {
                binding: base + images.len() as u32,
                count: 1,
                kind: ImageKind::Storage,
                shape: ImageShape::D2,
                component: Scalar::Float,
                arrayed: false,
                multisampled: false,
                depth: false,
                format: 37, // VK_FORMAT_R8G8B8A8_UNORM (NDVE_Output view)
                access: super::super::ACCESS_WRITE,
                instructions: stores,
                texel_swizzle: [2, 3, 4, 5],
            });
        }
        let sampler = uses_sampler.then(|| SamplerBinding {
            binding: base + 255,
            count: 2,
            address_modes: vec![[7; 3]; 2],
        });
        Some(Self {
            images,
            sampler,
            preserve_site_membership: mixed || auxiliary || storage,
        })
    }

    pub fn apply(&self, spec: &mut Specialization) {
        spec.images.clone_from(&self.images);
        spec.samplers = self.sampler.iter().cloned().collect();
    }

    pub fn slot_index(
        &self,
        kind: ImageKind,
        shape: ImageShape,
        arrayed: bool,
        component: Scalar,
        depth: bool,
    ) -> Option<usize> {
        self.images.iter().position(|b| {
            b.kind == kind
                && b.shape == shape
                && b.arrayed == arrayed
                && b.component == component
                && b.depth == depth
        })
    }

    pub fn validates(analysis: &Analysis, spec: &Specialization) -> bool {
        let domain = if spec.images.iter().any(|b| b.component == Scalar::Uint) {
            CanonicalSampledDomain::FloatAndUint2D
        } else {
            CanonicalSampledDomain::Float
        };
        let Some(expected) = Self::for_domain(analysis, domain) else {
            return false;
        };
        if spec.images.len() != expected.images.len() {
            return false;
        }
        let images_ok = spec
            .images
            .iter()
            .zip(&expected.images)
            .all(|(actual, want)| {
                actual.binding == want.binding
                    && (if want.kind == ImageKind::Storage {
                        actual.count == want.count
                    } else {
                        actual.count >= 1
                    })
                    && actual.kind == want.kind
                    && actual.shape == want.shape
                    && actual.component == want.component
                    && actual.arrayed == want.arrayed
                    && actual.multisampled == want.multisampled
                    && actual.depth == want.depth
                    && actual.format == want.format
                    && actual.access == want.access
                    && actual.instructions == want.instructions
                    && actual.texel_swizzle == want.texel_swizzle
            });
        let sampler_ok = match (&expected.sampler, spec.samplers.as_slice()) {
            (Some(expected), [sampler]) => {
                sampler.binding == expected.binding && sampler.runtime_array(true)
            }
            (None, []) => true,
            _ => false,
        };
        images_ok && sampler_ok
    }
}

fn sampled_shape(dim: u8) -> Option<(ImageShape, bool)> {
    match dim {
        0 => Some((ImageShape::D1, false)),
        1 => Some((ImageShape::D2, false)),
        2 => Some((ImageShape::D3, false)),
        3 => Some((ImageShape::Cube, false)),
        4 => Some((ImageShape::D1, true)),
        5 => Some((ImageShape::D2, true)),
        7 => Some((ImageShape::Cube, true)),
        _ => None,
    }
}

fn shape_order(shape: ImageShape) -> u8 {
    match shape {
        ImageShape::D1 => 0,
        ImageShape::D2 => 1,
        ImageShape::D3 => 2,
        ImageShape::Cube => 3,
        ImageShape::Buffer => 4,
    }
}
