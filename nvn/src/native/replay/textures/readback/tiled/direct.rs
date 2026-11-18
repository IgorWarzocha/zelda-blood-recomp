//! Surviving owned word texels retile straight into their final buffer owner.
use super::*;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

struct Part {
    coverage: std::sync::Arc<[std::ops::Range<usize>]>,
    scheduled: bool,
}

fn intersect(
    a: &[std::ops::Range<usize>],
    b: &[std::ops::Range<usize>],
) -> Vec<std::ops::Range<usize>> {
    let (mut ai, mut bi) = (0, 0);
    let mut out: Vec<std::ops::Range<usize>> = Vec::new();
    while ai < a.len() && bi < b.len() {
        let start = a[ai].start.max(b[bi].start);
        let end = a[ai].end.min(b[bi].end);
        if start < end {
            if let Some(last) = out.last_mut().filter(|last| last.end == start) {
                last.end = end;
            } else {
                out.push(start..end);
            }
        }
        if a[ai].end <= b[bi].end {
            ai += 1;
        } else {
            bi += 1;
        }
    }
    out
}

fn destination_ranges(
    coverage: &[std::ops::Range<usize>],
    offset: u64,
) -> Result<Vec<(u64, u64)>, Error> {
    coverage
        .iter()
        .map(|r| {
            Ok((
                offset.checked_add(r.start as u64).ok_or(Error::Argument)?,
                (r.end - r.start) as u64,
            ))
        })
        .collect()
}

enum Fallback {
    Alignment,
    Ownership,
    Destination,
}

fn observe(bytes: u64, partial_bytes: u64, table_bytes: u64, fallback: Option<Fallback>) {
    static ATTEMPTS: AtomicU64 = AtomicU64::new(0);
    static DIRECT: AtomicU64 = AtomicU64::new(0);
    static DIRECT_BYTES: AtomicU64 = AtomicU64::new(0);
    static PARTIAL: AtomicU64 = AtomicU64::new(0);
    static PARTIAL_BYTES: AtomicU64 = AtomicU64::new(0);
    static TABLE_BYTES: AtomicU64 = AtomicU64::new(0);
    static FALLBACK_BYTES: AtomicU64 = AtomicU64::new(0);
    static ALIGNMENT: AtomicU64 = AtomicU64::new(0);
    static OWNERSHIP: AtomicU64 = AtomicU64::new(0);
    static DESTINATION: AtomicU64 = AtomicU64::new(0);
    match fallback {
        None => {
            DIRECT.fetch_add(1, Relaxed);
            DIRECT_BYTES.fetch_add(bytes, Relaxed);
            if partial_bytes != 0 {
                PARTIAL.fetch_add(1, Relaxed);
                PARTIAL_BYTES.fetch_add(partial_bytes, Relaxed);
                TABLE_BYTES.fetch_add(table_bytes, Relaxed);
            }
        }
        Some(reason) => {
            FALLBACK_BYTES.fetch_add(bytes, Relaxed);
            match reason {
                Fallback::Alignment => &ALIGNMENT,
                Fallback::Ownership => &OWNERSHIP,
                Fallback::Destination => &DESTINATION,
            }
            .fetch_add(1, Relaxed);
        }
    }
    let attempts = ATTEMPTS.fetch_add(1, Relaxed) + 1;
    if attempts.is_power_of_two() {
        let direct = DIRECT.load(Relaxed);
        eprintln!(
            "nvn: direct image-to-buffer retile attempts={attempts} direct={direct} direct_bytes={} partial={} partial_bytes={} schedule_bytes={} fallback={} fallback_bytes={} fallback_alignment={} fallback_ownership={} fallback_destination={}; unique word stores into exact owned texels, no tiled scratch/fill/scatter; original publication and completion gates retained",
            DIRECT_BYTES.load(Relaxed),
            PARTIAL.load(Relaxed),
            PARTIAL_BYTES.load(Relaxed),
            TABLE_BYTES.load(Relaxed),
            attempts.saturating_sub(direct),
            FALLBACK_BYTES.load(Relaxed),
            ALIGNMENT.load(Relaxed),
            OWNERSHIP.load(Relaxed),
            DESTINATION.load(Relaxed),
        );
    }
}

impl Executor {
    pub(in crate::native::replay::textures) fn try_direct_image_to_buffer(
        &mut self,
        serial: u64,
        description: layout::TexDesc,
        allocation: layout::Layout,
        subresources: &std::collections::BTreeSet<(u32, u32)>,
        owned: &[std::ops::Range<usize>],
        target: u64,
        offset: u64,
    ) -> Result<bool, Error> {
        let bytes = owned.iter().map(|r| (r.end - r.start) as u64).sum();
        let levels = levels(description, allocation, subresources)?;
        let allocation = allocation.size;
        let parameters = levels
            .iter()
            .map(|(_, _, geometry)| parameters(description, geometry))
            .collect::<Result<Vec<_>, _>>()?;
        if offset % 4 != 0
            || owned.iter().any(|r| (r.start | r.end) % 4 != 0)
            || parameters
                .iter()
                .any(|p| p.base % 4 != 0 || p.row_bytes % 4 != 0 || p.stride % 4 != 0)
        {
            observe(bytes, 0, 0, Some(Fallback::Alignment));
            return Ok(false);
        }
        let mut full = Vec::with_capacity(levels.len());
        for &(layer, level, ref geometry) in &levels {
            full.push(self.texture_coverage(
                serial,
                description,
                layer,
                level,
                0..geometry.slices,
            )?);
        }
        // Complete coverage uses the simpler forward GOB address. Otherwise
        // intersect each immutable mip footprint with surviving ownership and
        // schedule only those words, including exact partial-slice boundaries.
        let complete = if let [only] = full.as_slice() {
            only.as_ref() == owned
        } else {
            super::super::super::coverage::merge(
                full.iter()
                    .flat_map(|ranges| ranges.iter().cloned())
                    .collect(),
            )
            .as_slice()
                == owned
        };
        let parts: Vec<_> = full
            .into_iter()
            .map(|coverage| {
                if complete {
                    Part {
                        coverage,
                        scheduled: false,
                    }
                } else {
                    let selected = intersect(&coverage, owned);
                    let scheduled = selected.as_slice() != coverage.as_ref();
                    Part {
                        coverage: selected.into(),
                        scheduled,
                    }
                }
            })
            .collect();
        let exact = complete
            || if let [only] = parts.as_slice() {
                only.coverage.as_ref() == owned
            } else {
                super::super::super::coverage::merge(
                    parts
                        .iter()
                        .flat_map(|p| p.coverage.iter().cloned())
                        .collect(),
                )
                .as_slice()
                    == owned
            };
        if !exact {
            observe(bytes, 0, 0, Some(Fallback::Ownership));
            return Ok(false);
        }
        let image = self.textures[&serial].id;
        let mut linear_bytes = 0u64;
        let mut partial_bytes = 0u64;
        let mut table_bytes = 0u64;
        for ((_, _, geometry), part) in levels.iter().zip(&parts) {
            if part.coverage.is_empty() {
                continue;
            }
            let level_bytes = u64::from(geometry.row_bytes)
                * u64::from(geometry.rows)
                * u64::from(geometry.slices);
            let table = if part.scheduled {
                part.coverage.len() as u64 * 8
            } else {
                0
            };
            linear_bytes = linear_bytes.max(level_bytes);
            if part.scheduled {
                partial_bytes += part
                    .coverage
                    .iter()
                    .map(|r| (r.end - r.start) as u64)
                    .sum::<u64>();
                table_bytes += table;
            }
        }
        if linear_bytes == 0 {
            return Err(Error::Argument);
        }
        let capacity = linear_bytes
            .checked_add(table_bytes)
            .ok_or(Error::Argument)?;
        if capacity > self.gpu.texture_retile_buffer_limit() {
            observe(bytes, 0, 0, Some(Fallback::Destination));
            return Ok(false);
        }
        let workspace = self.linear_image_workspace((capacity + 3) & !3)?;
        let linear = workspace.linear;
        let result = (|| {
            // Uploads may seal a physical prefix. Capture every immutable table
            // before the first pool write, beyond the largest linear mip copy.
            // The subsequent image-authority transaction performs no uploads.
            let mut schedules = Vec::with_capacity(parts.len());
            let mut table_offset = linear_bytes;
            for (parameters, part) in parameters.iter().zip(&parts) {
                let schedule = if part.scheduled && !part.coverage.is_empty() {
                    let written = destination_ranges(&part.coverage, offset)?;
                    let Some(prepared) = self
                        .gpu
                        .prepare_retile_texture_words(
                            linear,
                            allocation,
                            target,
                            offset,
                            *parameters,
                            written,
                            table_offset,
                        )
                        .map_err(Error::Renderer)?
                    else {
                        return Ok(false);
                    };
                    table_offset += part.coverage.len() as u64 * 8;
                    Some(prepared)
                } else {
                    None
                };
                schedules.push(schedule);
            }
            for ((((layer, level, _), parameters), part), schedule) in
                levels.iter().zip(&parameters).zip(&parts).zip(schedules)
            {
                if part.coverage.is_empty() {
                    continue;
                }
                self.copy_image_level_to_buffer(image, linear, description, *layer, *level)?;
                let copied = if let Some(prepared) = schedule {
                    self.gpu
                        .retile_texture_buffer_words(prepared)
                        .map_err(Error::Renderer)?;
                    true
                } else {
                    let written = destination_ranges(&part.coverage, offset)?;
                    self.gpu
                        .retile_texture_buffer_into(
                            linear, allocation, target, offset, parameters, &written,
                        )
                        .map_err(Error::Renderer)?
                };
                if !copied {
                    // Image authority is still live. A prior mip may already
                    // contain the same copied values; ordinary exact scatter
                    // may repeat those utility copies without a guest replay.
                    return Ok(false);
                }
            }
            Ok(true)
        })();
        let retired = self.finish_tiled_image_workspace(workspace);
        if result.is_ok() {
            retired?;
        }
        match result {
            Ok(direct) => {
                observe(
                    bytes,
                    partial_bytes,
                    table_bytes,
                    (!direct).then_some(Fallback::Destination),
                );
                Ok(direct)
            }
            Err(error) => Err(error),
        }
    }
}
