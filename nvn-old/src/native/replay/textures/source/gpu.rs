//! Read-only detiled images cache a native producer, never acquire its dirtiness.
use super::*;
use crate::native::DeviceSession;

pub(super) struct Boundary {
    buffer: Option<u64>,
    copies: Vec<(u64, u64, u64, u64)>,
    dirty_images: bool,
}

#[derive(Clone)]
pub(in crate::native::replay::textures) struct Proof {
    backing: Span,
    buffer: u64,
    native_version: u64,
    input_copies: Vec<(u64, u64, u64, u64)>,
    stamp: Option<::memory::CpuWriteStamp>,
}

impl Proof {
    fn matches_buffer(
        &self,
        backing: Span,
        buffer: Option<u64>,
        copies: &[(u64, u64, u64, u64)],
    ) -> bool {
        same_backing(self.backing, backing)
            && buffer == Some(self.buffer)
            && copies == self.input_copies
    }

    fn matches_observation(
        &self,
        runtime: &DeviceSession,
        native_version: u64,
    ) -> Result<bool, Error> {
        if self.native_version != native_version {
            return Ok(false);
        }
        if self.backing.cpu_address.is_some() {
            let Some(stamp) = &self.stamp else {
                return Ok(false);
            };
            if !runtime
                .shared
                .memory
                .lock()
                .map_err(|_| Error::Argument)?
                .cpu_write_unchanged(stamp)
                .map_err(|_| Error::Argument)?
            {
                return Ok(false);
            }
        }
        let old = self.backing;
        Ok(runtime.native_content_version(old.serial, old.offset, old.size)? == native_version)
    }

    pub(in crate::native::replay::textures) fn retained_source(
        &self,
    ) -> (
        Span,
        u64,
        u64,
        &[(u64, u64, u64, u64)],
        Option<&::memory::CpuWriteStamp>,
    ) {
        (
            self.backing,
            self.native_version,
            self.buffer,
            &self.input_copies,
            self.stamp.as_ref(),
        )
    }
}

fn same_backing(old: Span, backing: Span) -> bool {
    (
        old.serial,
        old.offset,
        old.size,
        old.storage_size,
        old.cpu_address,
    ) == (
        backing.serial,
        backing.offset,
        backing.size,
        backing.storage_size,
        backing.cpu_address,
    )
}

impl Texture {
    pub(in crate::native::replay::textures) fn source_backing(&self) -> Option<Span> {
        self.source
            .as_ref()
            .map(|s| s.backing())
            .or_else(|| self.gpu_source.as_ref().map(|s| s.backing))
    }
}

impl Executor {
    pub(in crate::native::replay::textures) fn gpu_source_copies(
        &self,
        backing: Span,
    ) -> Result<Vec<(u64, u64, u64, u64)>, Error> {
        let mut result = Vec::new();
        for pool in self.memory.pools.overlapping(&[backing]) {
            let owner = pool.shadow.span;
            let interval = if owner.serial == backing.serial {
                Some((backing.offset, backing.size))
            } else {
                owner
                    .cpu_address
                    .zip(backing.cpu_address)
                    .and_then(|(base, address)| {
                        let lo = base.max(address);
                        let hi = (base + owner.size).min(address + backing.size);
                        (lo < hi).then_some((lo - base, hi - lo))
                    })
            };
            if let Some((offset, size)) = interval {
                result.push((
                    pool.id,
                    offset,
                    size,
                    pool.shadow.input_copy_version(offset, size)?,
                ));
            }
        }
        result.sort_unstable();
        Ok(result)
    }

    pub(in crate::native::replay::textures) fn reuse_gpu_texture_source(
        &self,
        runtime: &DeviceSession,
        serial: u64,
        size: u64,
    ) -> Result<bool, Error> {
        if self.audit.enabled() || runtime.frame_dump.is_some() {
            return Ok(false);
        }
        let Some(texture) = self.memory.images.get(&serial) else {
            return Ok(false);
        };
        if texture.gpu_source.is_none() || texture.progress.pending() || texture.resident.is_some()
        {
            return Ok(false);
        }
        self.memory.pools.ensure_healthy(runtime)?;
        let definition = runtime
            .shared
            .textures
            .get(&serial)
            .ok_or(Error::Object(serial))?;
        let spans = definition.spans(runtime, size)?;
        runtime.counter_span_dependency(&spans)?;
        self.reuse_gpu_texture_source_spans(runtime, serial, &spans)
    }

    pub(in crate::native::replay::textures) fn reuse_gpu_texture_source_spans(
        &self,
        runtime: &DeviceSession,
        serial: u64,
        spans: &[Span],
    ) -> Result<bool, Error> {
        self.reuse_gpu_texture_source_search(runtime, serial, &mut AliasSource::new(spans))
    }

    pub(in crate::native::replay::textures) fn reuse_gpu_texture_source_search(
        &self,
        runtime: &DeviceSession,
        serial: u64,
        search: &mut AliasSource<'_>,
    ) -> Result<bool, Error> {
        if self.audit.enabled() || runtime.frame_dump.is_some() {
            return Ok(false);
        }
        let Some(texture) = self.memory.images.get(&serial) else {
            return Ok(false);
        };
        let Some(proof) = &texture.gpu_source else {
            return Ok(false);
        };
        if texture.progress.pending() || texture.resident.is_some() {
            return Ok(false);
        }
        let spans = search.spans;
        let [backing] = spans else {
            return Ok(false);
        };
        if !same_backing(proof.backing, *backing) {
            return Ok(false);
        }
        // This search cannot record copies, replace pools or acquire image
        // writers. Those physical gates belong to the whole preflight cohort,
        // not each historical image wrapper. CPU stamps remain per image and
        // native versions remain live on both sides of their observation.
        let boundary = if let Some(boundary) = &search.state().gpu {
            boundary.clone()
        } else {
            let boundary = std::sync::Arc::new(Boundary {
                buffer: self.memory.pools.get(&backing.serial).map(|pool| pool.id),
                copies: self.gpu_source_copies(*backing)?,
                dirty_images: self.memory.backings.any_overlap(spans, |owner| {
                    self.memory.images[&owner]
                        .resident
                        .as_ref()
                        .is_some_and(|r| !r.dirty.is_empty())
                }),
            });
            search.state().gpu = Some(boundary.clone());
            boundary
        };
        // Image writes have their own resident authority before canonical
        // publication advances native versions. Do not sample an older copy.
        if boundary.dirty_images
            || !proof.matches_buffer(*backing, boundary.buffer, &boundary.copies)
        {
            return Ok(false);
        }
        let version =
            runtime.native_content_version(backing.serial, backing.offset, backing.size)?;
        let valid = proof.matches_observation(runtime, version)?;
        if valid {
            report(true, serial, backing.size);
        }
        Ok(valid)
    }

    pub(in crate::native::replay) fn refresh_gpu_texture_sources(
        &mut self,
        runtime: &DeviceSession,
    ) -> Result<(), Error> {
        let previous = std::mem::replace(&mut self.preparing_image_consumer, true);
        let result = self.refresh_gpu_texture_sources_inner(runtime);
        self.preparing_image_consumer = previous;
        result
    }

    fn refresh_gpu_texture_sources_inner(&mut self, runtime: &DeviceSession) -> Result<(), Error> {
        if self.memory.cache.source_revision == self.memory.pools.source_revision() {
            return Ok(());
        }
        let prepared: Vec<_> = self
            .operation_textures
            .snapshot()
            .into_iter()
            .filter(|serial| {
                self.operation_textures.view_prepared(*serial)
                    && self
                        .memory
                        .images
                        .get(serial)
                        .is_some_and(|t| t.gpu_source.is_some())
            })
            .collect();
        if !prepared.is_empty() && !self.operation_textures.retained_sampled_sources.is_empty() {
            runtime.image_table_sources_healthy()?;
            self.memory.pools.ensure_healthy(runtime)?;
        }
        let mut retained = 0u64;
        for serial in prepared {
            if self.retained_texture_source_still_current(runtime, serial) {
                retained += 1;
                continue;
            }
            let definition = self
                .texture_definition(runtime, serial)
                .ok_or(Error::Object(serial))?;
            let desc = definition.desc;
            let geometry = definition.layout;
            if self.reuse_gpu_texture_source(runtime, serial, geometry.size)? {
                continue;
            }
            // Later stage/vertex inputs may have copied new bytes into this
            // source after an earlier image was prepared. Refresh the SAME
            // native image before any consuming operation, not stale bindings.
            let id = self.memory.images[&serial].id;
            let _ = self.prepare_texture_residency(runtime, serial, geometry.size, false)?;
            self.refresh_mapped_owner(runtime, serial)?;
            let info = layout::format_info(desc.format).map_err(texture_error)?;
            let extent = v::Extent3D {
                width: desc.width,
                height: if matches!(desc.target, 0 | 3) {
                    1
                } else {
                    desc.height
                },
                depth: if desc.target == 2 {
                    desc.depth.max(1)
                } else {
                    1
                },
            };
            let astc = (0x79..=0x94).contains(&desc.format);
            if let Some(source) = self
                .prepare_view_texture_source(runtime, serial, geometry, extent, info, astc, false)?
            {
                if let Some(bytes) = source.bytes {
                    self.upload_texture_storage(
                        serial,
                        id,
                        desc,
                        geometry,
                        extent,
                        info,
                        astc,
                        bytes,
                        source.proof.as_ref().and_then(|p| p.traffic_key()),
                    )?;
                }
                let native = self.memory.images.get_mut(&serial).ok_or(Error::Argument)?;
                native.source = source.proof;
                native.gpu_source = None;
                if let Some(backing) = native.source_backing() {
                    self.track_exact_texture_source(serial, backing);
                } else {
                    self.memory.cache.source_backings.remove(&serial);
                }
            }
            if self.memory.images[&serial].id != id {
                return Err(
                    Error::Argument.context("prepared image source changed native identity")
                );
            }
        }
        self.memory.cache.source_revision = self.memory.pools.source_revision();
        if retained != 0 {
            use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
            static SKIPPED: AtomicU64 = AtomicU64::new(0);
            let before = SKIPPED.fetch_add(retained, Relaxed);
            let after = before + retained;
            if before.leading_zeros() != after.leading_zeros() {
                eprintln!(
                    "nvn: prepared native image source refreshes skipped={after}; exact retained receipt still current after later body inputs"
                );
            }
        }
        Ok(())
    }

    /// The caller has resolved current image authority and admitted this
    /// ordered buffer producer, including its live/frozen dependencies.
    pub(in crate::native::replay::textures) fn admit_buffer_texture_replica(
        &mut self,
        runtime: &DeviceSession,
        serial: u64,
        backing: Span,
        geometry: layout::Layout,
        extent: v::Extent3D,
        info: layout::FormatInfo,
        astc: bool,
        stamp: Option<::memory::CpuWriteStamp>,
    ) -> Result<bool, Error> {
        let mut timing = crate::native::replay::phase_profile::Span::begin(
            "image-buffer-source",
            "buffer-owner",
        );
        timing.resource(serial, backing.size);
        let pool = self
            .memory
            .pools
            .get(&backing.serial)
            .ok_or(Error::Argument)?;
        let buffer = pool.id;
        timing.advance("source-proof");
        let native_version =
            runtime.native_content_version(backing.serial, backing.offset, backing.size)?;
        let input_copies = self.gpu_source_copies(backing)?;
        let native = self.memory.images.get(&serial).ok_or(Error::Argument)?;
        if !native.progress.pending()
            && native.resident.is_none()
            && let Some(proof) = &native.gpu_source
            && proof.matches_buffer(backing, Some(buffer), &input_copies)
            && proof.matches_observation(runtime, native_version)?
        {
            // A coarse preflight may have rejected the old replica because
            // another image owns overlapping storage. Exact route admission
            // above has already resolved its actual texel dependencies. Keep
            // the original proof, generation and allocation; no transfer.
            report(true, serial, backing.size);
            report_admitted_reuse(backing.size);
            return Ok(false);
        }
        let id = native.id;
        let proof = Proof {
            backing,
            buffer,
            native_version,
            input_copies,
            stamp,
        };
        let desc = runtime
            .shared
            .textures
            .get(&serial)
            .ok_or(Error::Object(serial))?
            .desc;
        timing.advance("gpu-conversion");
        self.upload_gpu_texture_storage(
            serial,
            id,
            desc,
            geometry,
            extent,
            info,
            astc,
            upload::GpuSourceData {
                buffer,
                offset: backing.offset,
                size: backing.size,
            },
        )?;
        timing.advance("cached-owner-install");
        let native = self.memory.images.get_mut(&serial).ok_or(Error::Argument)?;
        native.next_image_generation()?;
        self.memory.cache.canonical_bytes -= native.canonical_bytes;
        native.canonical_bytes = 0;
        native
            .shadow
            .lock()
            .map_err(|_| Error::Argument)?
            .replace(Default::default(), 0);
        native.source = None;
        native.resident = None;
        native.gpu_source = Some(proof);
        self.memory.backings.remove(&serial);
        runtime.track_resident_texture(serial, None)?;
        self.track_exact_texture_source(serial, backing);
        super::super::traffic::resident_edge(
            self.gpu.recorded().ok_or(Error::Argument)?,
            backing.size,
        );
        report(false, serial, backing.size);
        Ok(true)
    }
}

fn report_admitted_reuse(bytes: u64) {
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
    static REUSES: AtomicU64 = AtomicU64::new(0);
    static BYTES: AtomicU64 = AtomicU64::new(0);
    let bytes = BYTES.fetch_add(bytes, Relaxed) + bytes;
    let count = REUSES.fetch_add(1, Relaxed) + 1;
    if count.is_power_of_two() {
        eprintln!(
            "nvn: ordered image replica detiles skipped={count} logical_source_bytes={bytes}; exact route, original native/copy/CPU proof retained"
        );
    }
}

fn report(reused: bool, serial: u64, bytes: u64) {
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
    static COPIES: AtomicU64 = AtomicU64::new(0);
    static REUSES: AtomicU64 = AtomicU64::new(0);
    let count = if reused { &REUSES } else { &COPIES }.fetch_add(1, Relaxed) + 1;
    if count.is_power_of_two() {
        eprintln!(
            "nvn: readonly native image sources={count} reused={reused} texture={serial} bytes={bytes}; recorded GPU conversion cache, buffer producer retains guest authority and canonical release, reuse is proof validation not execution"
        );
    }
}
