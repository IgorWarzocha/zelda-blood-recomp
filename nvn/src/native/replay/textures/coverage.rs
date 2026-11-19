//! Exact immutable layout plans survive transient guest texture wrappers.
use super::*;
mod selection;
pub(super) use selection::{Selection, SelectionPlans};

type Ranges = std::sync::Arc<[std::ops::Range<usize>]>;
/// Construction validates interval order once. Consumers still check their live backing size.
#[derive(Clone)]
pub(in crate::native::replay) struct Texels(Ranges);
impl Texels {
    fn checked(ranges: Ranges) -> Result<Self, Error> {
        if ranges.iter().any(|r| r.is_empty()) || ranges.windows(2).any(|r| r[0].end > r[1].start) {
            return Err(Error::Argument);
        }
        Ok(Self(ranges))
    }
    pub(in crate::native::replay) fn fits(&self, size: usize) -> bool {
        self.0.last().is_none_or(|r| r.end <= size)
    }
    pub(super) fn ranges(self) -> Ranges {
        self.0
    }
}
impl std::ops::Deref for Texels {
    type Target = [std::ops::Range<usize>];
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}
type LayoutKey = [u32; 10];

fn layout_key(d: layout::TexDesc) -> LayoutKey {
    [
        d.target,
        d.format,
        d.flags,
        d.samples,
        d.width,
        d.height,
        d.depth,
        d.levels,
        d.stride,
        u32::from(d.packaged),
    ]
}

#[derive(Default)]
pub(super) struct WholePlans {
    entries: crate::native::fast_map::FastMap<LayoutKey, Texels>,
    requests: u64,
    reused: u64,
}

impl WholePlans {
    fn record(&mut self, reused: bool) {
        self.requests += 1;
        self.reused += u64::from(reused);
        if self.requests.is_power_of_two() {
            eprintln!(
                "nvn: immutable full texture coverage requests={} reused={} plans={}; exact layout texels retained, live writer and CPU proofs remain independent",
                self.requests,
                self.reused,
                self.entries.len(),
            );
        }
    }
}

impl Executor {
    pub(in crate::native::replay::textures) fn full_texture_coverage(
        &mut self,
        serial: u64,
        d: layout::TexDesc,
        geometry: layout::Layout,
    ) -> Result<Texels, Error> {
        if let Some(ranges) = self
            .memory
            .images
            .get(&serial)
            .and_then(|t| t.full_coverage.clone())
        {
            self.memory.cache.full_coverage.record(true);
            return Ok(ranges);
        }
        let key = layout_key(d);
        let existing = self.memory.cache.full_coverage.entries.get(&key).cloned();
        let reused = existing.is_some();
        let ranges = if let Some(ranges) = existing {
            ranges
        } else {
            let ranges = if geometry.layers == 1 && d.level_count() == 1 {
                let level = geometry.level_geometry(&d, 0, 0).map_err(texture_error)?;
                self.texture_coverage(serial, d, 0, 0, 0..level.slices)?
            } else {
                let mut ranges = Vec::new();
                for layer in 0..geometry.layers {
                    for level in 0..d.level_count() {
                        let shape = geometry
                            .level_geometry(&d, level, layer)
                            .map_err(texture_error)?;
                        ranges.extend_from_slice(&self.texture_coverage(
                            serial,
                            d,
                            layer,
                            level,
                            0..shape.slices,
                        )?);
                    }
                }
                Texels::checked(merge(ranges).into())?
            };
            self.memory
                .cache
                .full_coverage
                .entries
                .insert(key, ranges.clone());
            ranges
        };
        if let Some(texture) = self.memory.images.get_mut(&serial) {
            texture.full_coverage = Some(ranges.clone());
        }
        self.memory.cache.full_coverage.record(reused);
        Ok(ranges)
    }

    pub(in crate::native::replay::textures) fn texture_coverage(
        &mut self,
        serial: u64,
        d: layout::TexDesc,
        layer: u32,
        level: u32,
        slices: std::ops::Range<u32>,
    ) -> Result<Texels, Error> {
        let local = (layer, level, slices.start, slices.end);
        if let Some(ranges) = self
            .memory
            .images
            .get(&serial)
            .and_then(|t| t.coverage.get(&local))
        {
            return Ok(ranges.clone());
        }
        // Every immutable TexDesc address input, plus exact selected slices.
        // Swizzles/views/serials do not change the tiled texel byte footprint.
        let mut key = [0; 14];
        key[..10].copy_from_slice(&layout_key(d));
        key[10..].copy_from_slice(&[layer, level, slices.start, slices.end]);
        let ranges = if let Some(ranges) = self.texture_coverage.get(&key) {
            ranges.clone()
        } else {
            let ranges: std::sync::Arc<[std::ops::Range<usize>]> =
                layout::retile_ranges(&d, level, layer, slices)
                    .map_err(texture_error)?
                    .into();
            let ranges = Texels::checked(ranges)?;
            self.texture_coverage.insert(key, ranges.clone());
            let count = self.texture_coverage.len();
            if count.is_power_of_two() && count <= 65536 {
                eprintln!(
                    "nvn: immutable texture coverage plans={count} latest_ranges={}; shared across texture serials, exact padding/slice holes retained",
                    ranges.len()
                );
            }
            ranges
        };
        if let Some(texture) = self.memory.images.get_mut(&serial) {
            texture.coverage.insert(local, ranges.clone());
        }
        Ok(ranges)
    }

    pub(in crate::native::replay::textures) fn owned_texture_coverage(
        &self,
        serial: u64,
        ranges: std::sync::Arc<[std::ops::Range<usize>]>,
    ) -> std::sync::Arc<[std::ops::Range<usize>]> {
        let Some(owner) = self
            .memory
            .images
            .get(&serial)
            .and_then(|t| t.resident.as_ref())
        else {
            return ranges;
        };
        if owner.overwritten.is_empty() {
            return ranges;
        }
        subtract_ranges(&ranges, &owner.overwritten).into()
    }

    pub(in crate::native::replay::textures) fn same_texture_texels(
        &mut self,
        serial: u64,
        texture: &crate::native::texture::Texture,
        before: &[u8],
        after: &[u8],
    ) -> Result<bool, Error> {
        let d = texture.desc;
        let layout = texture.layout;
        if before.len() != after.len() || before.len() as u64 != layout.size {
            return Err(Error::Argument);
        }
        for layer in 0..layout.layers {
            for level in 0..d.level_count() {
                let geometry = layout
                    .level_geometry(&d, level, layer)
                    .map_err(texture_error)?;
                let ranges = self.texture_coverage(serial, d, layer, level, 0..geometry.slices)?;
                if ranges.iter().any(|r| before[r.clone()] != after[r.clone()]) {
                    return Ok(false);
                }
            }
        }
        Ok(true)
    }
}

pub(super) fn merge(mut ranges: Vec<std::ops::Range<usize>>) -> Vec<std::ops::Range<usize>> {
    ranges.sort_unstable_by_key(|r| r.start);
    let mut out: Vec<std::ops::Range<usize>> = Vec::new();
    for range in ranges {
        if let Some(last) = out.last_mut().filter(|last| last.end >= range.start) {
            last.end = last.end.max(range.end);
        } else {
            out.push(range)
        }
    }
    out
}

/// Both inputs are sorted unions. Keep only bytes not superseded by a later
/// ordered GPU writer; never widen to padding or another alias's texels.
pub(super) fn subtract_ranges(
    ranges: &[std::ops::Range<usize>],
    removed: &[std::ops::Range<usize>],
) -> Vec<std::ops::Range<usize>> {
    let mut out = Vec::new();
    let mut first = 0;
    for range in ranges {
        while first < removed.len() && removed[first].end <= range.start {
            first += 1
        }
        let mut cursor = range.start;
        let mut cut = first;
        while cut < removed.len() && removed[cut].start < range.end {
            if cursor < removed[cut].start {
                out.push(cursor..removed[cut].start.min(range.end));
            }
            cursor = cursor.max(removed[cut].end);
            if cursor >= range.end {
                break;
            }
            cut += 1;
        }
        if cursor < range.end {
            out.push(cursor..range.end)
        }
    }
    out
}
