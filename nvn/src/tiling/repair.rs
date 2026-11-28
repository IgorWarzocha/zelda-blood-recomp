//! One ordered D32 acquisition. Extra reads need a positive raw-plane proof
//! at the same cut, and may remove only the old-image preservation work.
use super::{
    Region, islands,
    region::coverage,
    window::{Window, Windows},
};
use crate::{PhysicalSlice, Surface, TextureRegion, allocation::Span};
use ash::vk;
use std::{borrow::Cow, ops::Range, sync::Arc};

pub struct DepthRepair {
    image: Surface,
    raw: Span,
    layout: DepthLayout,
    required: Vec<Range<u64>>,
    expanded: Option<Vec<Range<u64>>>,
    pub(super) plan: Windows,
    pub(super) sparse_decline: &'static str,
    pub(super) alternative: &'static str,
}

// All other address digits are fixed by supports_alias_repair (2D D32, Z=0).
#[derive(PartialEq)]
struct DepthLayout {
    image: TextureRegion,
    base: u64,
    row_bytes: u32,
    rows: u32,
    tile_h: u32,
}

impl From<&Region> for DepthLayout {
    fn from(r: &Region) -> Self {
        let g = r.geometry;
        Self {
            image: r.image,
            base: g.base,
            row_bytes: g.row_bytes,
            rows: g.rows,
            tile_h: g.tile_h,
        }
    }
}

impl Region {
    pub fn supports_alias_repair(&self) -> bool {
        self.format.format == vk::Format::D32_SFLOAT
            && self.aspect() == vk::ImageAspectFlags::DEPTH
            && islands::supports(self)
    }

    /// Both masks are relative to this raw slice. Ask for additional current
    /// bytes only when the exact required import would seed a native rectangle.
    /// The lender may include bytes from an already required preceding export.
    pub fn plan_depth_repair(
        &self,
        raw: &PhysicalSlice,
        image: &Surface,
        required: Vec<Range<u64>>,
        available: impl FnOnce(&[Range<u64>]) -> Vec<Range<u64>>,
    ) -> Option<DepthRepair> {
        let full = required == self.ranges();
        if !self.supports_alias_repair()
            || image.0.info.format != vk::Format::D32_SFLOAT
            || image.0.astc.is_some()
            || required.is_empty()
            || !valid_ranges(&required)
            || required.last()?.end > raw.size()
            || (!full && !contains(self.ranges(), &required))
        {
            return None;
        }
        let aligned = (raw.span.offset + self.geometry.base).is_multiple_of(4);
        let sparse = Windows::select(self, &required, !full, true, aligned);
        let sparse_decline = sparse.decline;
        let mut result = DepthRepair {
            image: image.clone(),
            raw: raw.span.clone(),
            layout: self.into(),
            required,
            expanded: None,
            plan: sparse,
            sparse_decline,
            alternative: "unneeded",
        };
        if let [(window, true)] = result.plan.rects.as_slice() {
            // A word-aligned physical source also bounds the cost of a seed-free
            // candidate to one raw-word load and one scratch store per texel.
            result.alternative = if aligned {
                match alternative(self, raw.size(), window, &result.required, available) {
                    Ok((plan, exact)) => {
                        result.plan = plan;
                        result.expanded = Some(exact);
                        "selected"
                    }
                    Err(reason) => reason,
                }
            } else {
                "unaligned_raw"
            };
        }
        Some(result)
    }
}

fn alternative(
    region: &Region,
    raw_size: u64,
    window: &Window,
    required: &[Range<u64>],
    available: impl FnOnce(&[Range<u64>]) -> Vec<Range<u64>>,
) -> Result<(Windows, Vec<Range<u64>>), &'static str> {
    // Clip the loan to actual texels in the sparse preservation window. Even
    // a complete raw loan need never expand the image write beyond this box.
    let bounds = if window.image == region.image {
        Cow::Borrowed(region.ranges())
    } else {
        Cow::Owned(
            coverage(
                region.geometry,
                0,
                window.origin,
                [window.row, window.rows, 1],
            )
            .map_err(|_| "window_coverage")?,
        )
    };
    let mut available = available(&bounds);
    if available.last().is_some_and(|r| r.end > raw_size) {
        return Err("raw_slice_bounds");
    }
    if !valid_ranges(&available) || !contains(&bounds, &available) {
        return Err("insufficient_authority");
    }
    // Extra partial lanes need no repair and cannot form a native texel.
    // Adjacent authority fragments may together cover one complete texel.
    let base = region.geometry.base;
    if available
        .iter()
        .any(|r| ((r.start ^ base) | (r.end ^ base)) & 3 != 0)
    {
        available.dedup_by(|later, prior| {
            if later.start != prior.end {
                return false;
            }
            prior.end = later.end;
            true
        });
        available.retain_mut(|r| {
            r.start = base + (r.start - base).next_multiple_of(4);
            r.end = base + ((r.end - base) & !3);
            !r.is_empty()
        });
    }
    if !contains(&available, required) {
        return Err("incomplete_required_texel");
    }
    if available == required {
        return Err("no_extra_authority");
    }
    // The loan is already a disjoint subset of the actual rectangle's texel
    // runs. Equal cardinality proves a complete overwrite, including row gaps.
    let bytes = |runs: &[Range<u64>]| runs.iter().map(|r| r.end - r.start).sum::<u64>();
    let selected_bytes = bytes(&available);
    let (rects, island_envelope) = if selected_bytes == u64::from(window.size) {
        (vec![(window.clone(), false)], 0)
    } else {
        let islands = islands::windows(region, window, &available, true)?;
        (
            islands.into_iter().map(|r| (r, false)).collect(),
            window.size,
        )
    };
    // Charge the raw payload, dense compute footprint rounded per workgroup,
    // and both endpoints of each Vulkan copy. The masked path additionally
    // copies the old rectangle to scratch. Its mask upload/lookups and scratch
    // preservation loads are omitted, conservatively favoring the sparse plan.
    let work = |w: &Window| u64::from(w.size).next_multiple_of(64 * 4);
    let sparse = bytes(required) + work(window) + 4 * u64::from(window.size);
    let overwrite = selected_bytes
        + rects
            .iter()
            .map(|(w, _)| work(w) + 2 * u64::from(w.size))
            .sum::<u64>();
    if overwrite >= sparse {
        return Err("sparse_cost");
    }
    Ok((
        Windows {
            rects,
            island_envelope,
            full_fallbacks: 0,
            decline: "none",
        },
        available,
    ))
}

pub(super) fn valid_ranges(ranges: &[Range<u64>]) -> bool {
    ranges.iter().all(|r| !r.is_empty()) && ranges.windows(2).all(|w| w[0].end <= w[1].start)
}

fn contains(available: &[Range<u64>], needed: &[Range<u64>]) -> bool {
    let mut cursor = 0;
    for r in needed {
        let mut at = r.start;
        while at < r.end {
            if available.get(cursor).is_some_and(|a| a.end <= at) {
                cursor += 1;
                if available.get(cursor).is_some_and(|a| a.end <= at) {
                    cursor += available[cursor..].partition_point(|a| a.end <= at);
                }
            }
            let Some(a) = available.get(cursor).filter(|a| a.start <= at) else {
                return false;
            };
            at = a.end;
        }
    }
    true
}

impl DepthRepair {
    pub fn required(&self) -> &[Range<u64>] {
        &self.required
    }

    pub(super) fn exact(&self) -> &[Range<u64>] {
        self.expanded.as_deref().unwrap_or(&self.required)
    }

    pub(super) fn matches(
        &self,
        region: &Region,
        raw: &PhysicalSlice,
        image: &Surface,
        required: &[Range<u64>],
    ) -> bool {
        Arc::ptr_eq(&self.image.0, &image.0)
            && Arc::ptr_eq(&self.raw.buffer, &raw.span.buffer)
            && self.raw.offset == raw.span.offset
            && self.raw.len == raw.size()
            && region.supports_alias_repair()
            && self.layout == region.into()
            && (std::ptr::eq(self.required(), required) || self.required == required)
    }
}
