//! Jobs pin release catalogues; only selected leaves enter working input ranges.
use super::*;
use crate::native::{range_versions::Versions, replay::Range};
use std::{collections::HashSet, sync::Arc};

pub(in crate::native::asynchronous::snapshots) struct Queued {
    catalog: Arc<Catalog>,
    native: ::memory::CpuWriteSnapshot,
    versions: HashMap<u64, Versions>,
}

impl Queued {
    pub(in crate::native::asynchronous::snapshots) fn retained_len(
        &self,
        sources: &mut HashSet<usize>,
    ) -> usize {
        let mut bytes = std::mem::size_of::<Self>()
            + self.native.retained_len()
            + self.versions.capacity() * std::mem::size_of::<(u64, Versions)>();
        if sources.insert(Arc::as_ptr(&self.catalog) as usize) {
            bytes += self.catalog.retained_len(sources);
        }
        bytes
            + self
                .versions
                .values()
                .map(Versions::retained_len)
                .sum::<usize>()
    }
}

impl Runtime {
    pub(in crate::native::asynchronous::snapshots) fn capture_mapped_cpu_releases(
        &self,
        packet: &mut Packet,
    ) -> Result<(), Error> {
        let mut timing = crate::native::replay::phase_profile::Span::begin(
            "cpu-released-catalog",
            "native-page-observation",
        );
        let (catalog, versions) = {
            let visibility = self
                .asynchronous
                .visibility
                .lock()
                .map_err(|_| Error::Argument)?;
            let catalog = visibility.flushed.clone();
            let versions = catalog
                .pools
                .keys()
                .map(|serial| {
                    (
                        *serial,
                        visibility
                            .texture_sources
                            .get(serial)
                            .cloned()
                            .unwrap_or_default(),
                    )
                })
                .collect();
            (catalog, versions)
        };
        if catalog.pools.is_empty() {
            packet.released = None;
            return Ok(());
        }
        let ranges: Vec<_> = catalog
            .pools
            .values()
            .flat_map(|pool| pool.cpu_ranges.iter().copied())
            .collect();
        timing.resource(
            catalog.pools.len() as u64,
            ranges.iter().map(|range| range.1).sum(),
        );
        let native = self
            .memory
            .lock()
            .map_err(|_| Error::Argument)?
            .cpu_write_observation_snapshot(&ranges);
        packet.released = match native {
            Ok(native) => Some(Arc::new(Queued {
                catalog,
                native,
                versions,
            })),
            Err(error) => {
                static REPORTED: std::sync::Once = std::sync::Once::new();
                REPORTED.call_once(|| eprintln!(
                    "nvn: mapped release observation unavailable: {error:?}; uncaptured leaves retain checkpoint/GPU discovery and executed guards"
                ));
                None
            }
        };
        Ok(())
    }

    pub(in crate::native::asynchronous::snapshots) fn capture_released_queued_target(
        &self,
        range: Range,
    ) -> Result<bool, Error> {
        let spans = self.gpu_spans(range.address, range.size)?;
        let live: Vec<_> = spans
            .iter()
            .map(|span| self.pool_info(span.pool))
            .collect::<Result<_, _>>()?;
        // Immutable payloads need no later native read, but they still cannot
        // overwrite a live buffer/image producer or immutable canonical result.
        if !self.pointer_capture_cpu_owned(&spans)? {
            return Ok(false);
        }
        let mut visibility = self
            .asynchronous
            .visibility
            .lock()
            .map_err(|_| Error::Argument)?;
        let Some(packet) = &visibility.active else {
            return Ok(false);
        };
        let Some(queued) = packet.released.clone() else {
            return Ok(false);
        };
        let ticket = packet.ticket;
        let epoch = packet.epoch;
        let mut added = Vec::new();
        for (span, live) in spans.iter().zip(live) {
            let Some(pool) = queued.catalog.pools.get(&span.serial) else {
                continue;
            };
            if !(span.pool == pool.object
                && live.serial == pool.info.serial
                && live.generation == pool.info.generation
                && live.base == pool.info.base
                && live.cpu_base == pool.info.cpu_base
                && live.size == pool.info.size
                && live.flags == pool.info.flags)
            {
                continue;
            }
            for (offset, size) in packet.target_gaps(*span) {
                for index in pool.index.overlapping(span.serial, offset, size) {
                    let release = &pool.ranges[index];
                    let start = offset.max(release.snapshot.offset);
                    let end = (offset + size)
                        .min(release.snapshot.offset + release.snapshot.bytes.len() as u64);
                    if start >= end {
                        continue;
                    }
                    let address = span.cpu_address.ok_or(Error::Argument)? + start - span.offset;
                    let Some(proof) = &release.snapshot.cpu_proof else {
                        continue;
                    };
                    // Recording and canonical writes both update this version.
                    // Later writes are reconciled below with ordinary ticket
                    // and exact CPU-delta semantics, not a current-byte veto.
                    if queued
                        .versions
                        .get(&span.serial)
                        .map_or(Ok(0), |v| v.version(start, end - start))?
                        > release.epoch
                        || !queued.native.matches_stamp(
                            &proof.stamp,
                            ::memory::GuestAddr::new(address),
                            end - start,
                        )
                    {
                        continue;
                    }
                    let mut snapshot = release.slice(start, end);
                    let first = visibility
                        .writes
                        .partition_point(|event| event.epoch <= epoch);
                    for event in &visibility.writes[first..] {
                        if event.serial == snapshot.serial {
                            snapshot.invalidate(
                                event.offset,
                                event.size,
                                event.ticket < ticket,
                                event.facts(),
                            );
                        }
                    }
                    added.push(snapshot);
                }
            }
        }
        let packet = visibility.active.as_mut().ok_or(Error::Argument)?;
        if !added.is_empty() {
            packet.ranges.extend(added);
            packet.index = index::Index::build(&packet.ranges);
        }
        Ok(spans
            .into_iter()
            .all(|span| packet.target_gaps(span).is_empty()))
    }
}
