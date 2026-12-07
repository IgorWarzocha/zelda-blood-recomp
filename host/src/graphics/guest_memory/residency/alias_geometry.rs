//! Compose image layout with an already-established physical pool span.
use super::*;
use crate::graphics::guest_memory::pool::StorageSpan;

#[inline]
fn next_geometry_id() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

pub(super) struct AliasGeometry {
    /// Globally unique monotonic geometry identity (prevents ABA across drops).
    pub id: u64,
    /// Positive coverage by the committed byte ledger. Overwrites replace
    /// producers but only retirement can remove coverage. A pending-only
    /// producer must never publish this receipt.
    pub committed_coverage: AtomicU64,
    pub ranges: Vec<Range<u64>>,
    /// Affine CPU-mapped storage. The same physical intervals drive page guards and GPU transfers.
    pub cpu: Option<(Arc<Pool>, u64)>,
    pub backing: nvn::PhysicalSlice,
    pub region: Result<Arc<nvn::tiling::Region>, String>,
}

#[derive(Default)]
pub(super) struct Cache {
    backing: Option<(u64, Vec<StorageSpan>)>,
    views: platform::fast_hash::FastHashMap<RegionKey, Vec<Arc<AliasGeometry>>>,
}

impl Owner {
    pub(super) fn alias_geometry(
        &mut self,
        pools: &Index,
        region: nvn::TextureRegion,
    ) -> Result<&[Arc<AliasGeometry>], BootFault> {
        // Logical candidate directories may outlive their backing. Only
        // admitted operands (including a complete fallback) get geometry.
        if !self.pool.is_live() {
            return Err(fault((
                "NVN image operand uses retired allocation",
                self.pool.serial,
            )));
        }
        let revision = self.mapping.number();
        let cache = &mut self.aliases;
        if cache
            .backing
            .as_ref()
            .is_none_or(|(old, _)| *old != revision)
        {
            let next = pools.device_backings(&self.pool, self.storage, self.layout.size);
            if let Some((_, old)) = &cache.backing
                && !cache.views.is_empty()
                && (!old.is_empty() || !next.is_empty())
                && (next.len() != old.len()
                    || next.iter().zip(old).any(|(right, left)| {
                        (right.pool.serial, right.offset, right.bytes)
                            != (left.pool.serial, left.offset, left.bytes)
                    }))
            {
                return Err(unsupported(
                    "NVN GPU image alias",
                    "remapped resident texture",
                ));
            }
            cache.backing = Some((revision, next));
        }
        let (_, spans) = cache.backing.as_ref().unwrap();
        if spans.is_empty() {
            return Ok(&[]);
        }
        // The page guard controls CPU observation independently of GPU authority.
        if spans.iter().any(|span| !span.pool.is_live()) {
            return Err(fault("NVN image alias physical owner retired"));
        }
        let key = RegionKey::new(0, region);
        use std::collections::hash_map::Entry;
        let entry = match cache.views.entry(key) {
            Entry::Occupied(ready) => return Ok(ready.into_mut()),
            Entry::Vacant(entry) => entry,
        };
        if !matches!(&spans[..], [span] if span.bytes == self.layout.size) {
            let geometry = spans
                .iter()
                .map(|span| {
                    let backing = span.pool.physical(span.offset, span.bytes)?;
                    let start = backing.address();
                    Ok(Arc::new(AliasGeometry {
                        id: next_geometry_id(),
                        committed_coverage: AtomicU64::default(),
                        backing,
                        cpu: None,
                        ranges: vec![start..start + span.bytes],
                        region: Err("fragmented device-only image backing".into()),
                    }))
                })
                .collect::<Result<Vec<_>, BootFault>>()?;
            return Ok(entry.insert(geometry));
        }
        let span = &spans[0];
        let backing = span.pool.physical(span.offset, span.bytes)?;
        let info = nvn::guest_layout::format_info(self.desc.format).map_err(fault)?;
        let level = self
            .layout
            .level_geometry(&self.desc, region.level, region.layer)
            .map_err(fault)?;
        let transform = if self.desc.samples <= 1 {
            let stride = if self.desc.is_linear() {
                guest_layout::linear_stride(&self.desc).map_err(fault)?
            } else {
                0
            };
            nvn::tiling::Region::new(info, level, stride, region)
                .map(Arc::new)
                .map_err(|error| error.to_string())
        } else {
            Err("multisample image alias".into())
        };
        let base = backing.address();
        let ranges = if let Ok(shape) = &transform {
            shape
                .ranges()
                .iter()
                .map(|r| base + r.start..base + r.end)
                .collect()
        } else {
            // Unsupported representations stop only when another plane
            // actually intersects them. Never grant them raw authority.
            vec![base..base + span.bytes]
        };
        let geometry = Arc::new(AliasGeometry {
            id: next_geometry_id(),
            committed_coverage: AtomicU64::default(),
            ranges,
            cpu: span
                .pool
                .source
                .map(|base| (span.pool.clone(), base + span.offset)),
            backing,
            region: transform,
        });
        Ok(entry.insert(vec![geometry]))
    }
}
