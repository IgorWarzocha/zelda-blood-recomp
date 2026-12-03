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

#[derive(Clone, Copy)]
struct FixedComputeImage {
    float_slots: &'static [u32],
    uint_slot: Option<u32>,
    image_slot: u32,
    component: Scalar,
    format: u32,
    opcode: u32,
    access: u32,
}

impl FixedComputeImage {
    const fn output(
        float_slots: &'static [u32],
        image_slot: u32,
        component: Scalar,
        format: u32,
    ) -> Self {
        Self {
            float_slots,
            uint_slot: None,
            image_slot,
            component,
            format,
            opcode: 0xb9b,
            access: super::super::ACCESS_WRITE,
        }
    }

    fn sampled(self, driver: super::super::DriverLayout, usage: ImageUse) -> Option<Scalar> {
        let ImageHandle::Constant { bank: 0, byte } = usage.handle else {
            return None;
        };
        let slot = byte.checked_sub(driver.texture_start())?;
        if self.uint_slot == Some(slot) {
            Some(Scalar::Uint)
        } else if self.float_slots.contains(&slot) {
            Some(Scalar::Float)
        } else {
            None
        }
    }
}

impl CanonicalSampledLayout {
    /// Derive the default descriptor layout from source analysis. An authored
    /// compute domain may declare a typed intermediate and one fixed image.
    /// Live view, type and membership still require qualification.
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
                    Stage::Vertex | Stage::Fragment | Stage::Mesh | Stage::Compute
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
        // Offsets within the compute texture and image handle tables.
        let fixed = match (
            analysis.program.stage,
            driver.kind,
            driver.uniform_buffers,
            driver.storage_buffers,
            driver.textures,
            driver.images,
        ) {
            // Supplemental output, primary intermediate, NDSR output.
            // 37 = R8G8B8A8_UNORM, 64 = A2B10G10R10_UNORM_PACK32.
            (Stage::Compute, super::super::DriverKind::Compute, 0, 0, 3, 1) => {
                Some(FixedComputeImage::output(&[8, 16], 0, Scalar::Float, 37))
            }
            (Stage::Compute, super::super::DriverKind::Compute, 0, 4, 5, 1) => {
                Some(FixedComputeImage::output(&[32], 0, Scalar::Float, 64))
            }
            (Stage::Compute, super::super::DriverKind::Compute, 0, 3, 4, 2) => {
                Some(FixedComputeImage::output(&[0, 24], 8, Scalar::Float, 37))
            }
            // AGL NDSR: classifier intermediate, packed output view, and
            // grouped HDR output. Main+14e3920 / +14e4204 bind the actual
            // resources; these are executable candidates, not view authority.
            (Stage::Compute, super::super::DriverKind::Compute, 0, 10, 4, 1)
                if driver.roots[0] == 29 =>
            {
                Some(FixedComputeImage::output(&[24], 0, Scalar::Uint, 81))
            }
            // Resolve reads the classifier's unsigned TIC at slot 4 and
            // NDSR row 0's normalized LUT at slot 6. The destination is the
            // original R32_UINT alias registered at Main+251d78.
            (Stage::Compute, super::super::DriverKind::Compute, 11, 9, 7, 2)
                if driver.roots[0] == 29 =>
            {
                Some(FixedComputeImage {
                    float_slots: &[48],
                    uint_slot: Some(32),
                    image_slot: 8,
                    component: Scalar::Uint,
                    format: 98,
                    opcode: 0x59f,
                    access: super::super::ACCESS_READ | super::super::ACCESS_WRITE,
                })
            }
            (Stage::Compute, super::super::DriverKind::Compute, 0, 0, 6, 3)
                if driver.roots[0] == 29 =>
            {
                Some(FixedComputeImage::output(&[24, 40], 16, Scalar::Uint, 98))
            }
            (Stage::Compute, super::super::DriverKind::Compute, 0, 3, 1, 2)
                if driver.roots[0] == 29 =>
            {
                Some(FixedComputeImage::output(&[0], 8, Scalar::Float, 122))
            }
            _ => None,
        };
        // AGL compute passes bind their image table directly in C0. One
        // declaration per *used handle slot*, not per format or current TIC:
        // the same program can operate on differently formatted ping-pongs.
        let slot_images = fixed.is_none()
            && analysis.program.stage == Stage::Compute
            && driver.kind == super::super::DriverKind::Compute
            && driver.roots == [0; 8]
            && (1..=4).contains(&driver.images)
            && typed().any(|u| u.kind == ImageKind::Storage);
        let mut slots = BTreeMap::<u32, ImageBinding>::new();
        // Map (shape_ord, arrayed) -> (shape, arrayed, has_non_comparison)
        let mut dims: BTreeMap<(u8, bool), (ImageShape, bool, bool)> = BTreeMap::new();
        for usage in typed() {
            if slot_images {
                let ImageHandle::Constant { bank: 0, byte } = usage.handle else {
                    return None;
                };
                if usage.kind == ImageKind::Storage {
                    let offset = byte.checked_sub(driver.image_start())?;
                    if !offset.is_multiple_of(8) || offset / 8 >= u32::from(driver.images) {
                        return None;
                    }
                    let shape = match usage.dimension {
                        3 => ImageShape::D2,
                        5 => ImageShape::D3,
                        _ => return None,
                    };
                    // Only full surface stores and surface loads. Never use
                    // an unformatted declaration for an atomic.
                    if !matches!(
                        (usage.opcode, usage.access),
                        (0xb97, super::super::ACCESS_READ) | (0xb9b, super::super::ACCESS_WRITE)
                    ) {
                        return None;
                    }
                    let row = slots.entry(byte).or_insert_with(|| ImageBinding {
                        binding: 0,
                        count: 1,
                        kind: ImageKind::Storage,
                        shape,
                        component: Scalar::Float,
                        arrayed: false,
                        multisampled: false,
                        depth: false,
                        format: 0,
                        access: 0,
                        instructions: Vec::new(),
                        texel_swizzle: [2, 3, 4, 5],
                    });
                    if row.shape != shape {
                        return None;
                    }
                    row.access |= usage.access;
                    row.instructions.push(usage.instruction);
                    continue;
                }
                let offset = byte.checked_sub(driver.texture_start())?;
                if !offset.is_multiple_of(8) || offset / 8 >= u32::from(driver.textures) {
                    return None;
                }
            }
            if usage.kind == ImageKind::Storage {
                let fixed = fixed?;
                if usage.opcode != fixed.opcode
                    || usage.access != fixed.access
                    || usage.dimension != 3
                    || usage.handle
                        != (ImageHandle::Constant {
                            bank: 0,
                            byte: driver.image_start() + fixed.image_slot,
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

        let storage = !stores.is_empty();
        let fixed = if storage { Some(fixed?) } else { None };
        if let Some(fixed) = fixed
            && (dims
                .keys()
                .any(|&(shape, arrayed)| shape != shape_order(ImageShape::D2) || arrayed)
                || typed()
                    .filter(|u| u.kind == ImageKind::Sampled)
                    .any(|u| u.comparison || fixed.sampled(driver, u).is_none()))
        {
            return None;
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
            let fixed_uint = fixed.is_some_and(|f| f.uint_slot.is_some());
            if shape != ImageShape::D3 && !fixed_uint {
                classes.push((Scalar::Float, true));
            }
            if (mixed || fixed_uint) && shape == ImageShape::D2 && has_non_comparison {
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
                    let numeric_ok = if let Some(fixed) = fixed {
                        fixed.sampled(driver, usage) == Some(component)
                    } else {
                        component != Scalar::Uint || usage.supports_canonical_uint()
                    };
                    if u_shape == shape
                        && u_arrayed == arrayed
                        && numeric_ok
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
        if (images.is_empty() && slots.is_empty())
            || (mixed && !images.iter().any(|b| b.component == Scalar::Uint))
        {
            return None;
        }
        for mut row in slots.into_values() {
            row.binding = base + images.len() as u32;
            images.push(row);
        }
        if let Some(fixed) = fixed {
            // These output passes reach different C0 slots, but each writes
            // one D2 image. A declared but unused image slot needs no row.
            // The bound output view must still match at live alignment.
            if images.len() >= 255 {
                return None;
            }
            images.push(ImageBinding {
                binding: base + images.len() as u32,
                count: 1,
                kind: ImageKind::Storage,
                shape: ImageShape::D2,
                component: fixed.component,
                arrayed: false,
                multisampled: false,
                depth: false,
                format: fixed.format,
                access: fixed.access,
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
            preserve_site_membership: mixed || auxiliary || storage || slot_images,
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
        let domain = if analysis.program.stage != Stage::Compute
            && spec
                .images
                .iter()
                .any(|b| b.kind == ImageKind::Sampled && b.component == Scalar::Uint)
        {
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
