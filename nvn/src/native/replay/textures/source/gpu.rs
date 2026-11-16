//! Read-only detiled images cache a native producer, never acquire its dirtiness.
use super::*;
mod exported;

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
    exported: bool,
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
        for pool in self.pools.overlapping(&[backing]) {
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
        runtime: &Runtime,
        serial: u64,
        size: u64,
    ) -> Result<bool, Error> {
        if self.audit.enabled() || runtime.frame_dump.is_some() {
            return Ok(false);
        }
        let Some(texture) = self.textures.get(&serial) else {
            return Ok(false);
        };
        if texture.gpu_source.is_none() || texture.progress.pending() || texture.resident.is_some()
        {
            return Ok(false);
        }
        self.pools.ensure_healthy(runtime)?;
        let definition = runtime.textures.get(&serial).ok_or(Error::Object(serial))?;
        let spans = runtime.gpu_spans(definition.storage, size)?;
        runtime.counter_span_dependency(&spans)?;
        self.reuse_gpu_texture_source_spans(runtime, serial, &spans)
    }

    pub(in crate::native::replay::textures) fn reuse_gpu_texture_source_spans(
        &self,
        runtime: &Runtime,
        serial: u64,
        spans: &[Span],
    ) -> Result<bool, Error> {
        self.reuse_gpu_texture_source_search(runtime, serial, &mut AliasSource::new(spans))
    }

    pub(in crate::native::replay::textures) fn reuse_gpu_texture_source_search(
        &self,
        runtime: &Runtime,
        serial: u64,
        search: &mut AliasSource<'_>,
    ) -> Result<bool, Error> {
        if self.audit.enabled() || runtime.frame_dump.is_some() {
            return Ok(false);
        }
        let Some(texture) = self.textures.get(&serial) else {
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
        let old = proof.backing;
        if (
            old.serial,
            old.offset,
            old.size,
            old.storage_size,
            old.cpu_address,
        ) != (
            backing.serial,
            backing.offset,
            backing.size,
            backing.storage_size,
            backing.cpu_address,
        ) {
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
                buffer: self.pools.get(&old.serial).map(|pool| pool.id),
                copies: self.gpu_source_copies(old)?,
                dirty_images: self
                    .texture_residents
                    .overlapping(spans)
                    .iter()
                    .any(|owner| {
                        self.textures[owner]
                            .resident
                            .as_ref()
                            .is_some_and(|r| !r.dirty.is_empty())
                    }),
            });
            search.state().gpu = Some(boundary.clone());
            boundary
        };
        if boundary.buffer != Some(proof.buffer)
            || boundary.copies != proof.input_copies
            || runtime.native_content_version(old.serial, old.offset, old.size)?
                != proof.native_version
        {
            return Ok(false);
        }
        // Image writes have their own resident authority before canonical
        // publication advances native versions. Do not sample an older copy.
        if boundary.dirty_images {
            return Ok(false);
        }
        if old.cpu_address.is_some() {
            let Some(stamp) = &proof.stamp else {
                return Ok(false);
            };
            if !runtime
                .memory
                .lock()
                .map_err(|_| Error::Argument)?
                .cpu_write_unchanged(stamp)
                .map_err(|_| Error::Argument)?
            {
                return Ok(false);
            }
        }
        let valid = runtime.native_content_version(old.serial, old.offset, old.size)?
            == proof.native_version;
        if valid {
            report(true, serial, backing.size);
            if proof.exported {
                exported::reused(serial, backing.size);
            }
        }
        Ok(valid)
    }

    pub(in crate::native::replay) fn refresh_gpu_texture_sources(
        &mut self,
        runtime: &Runtime,
    ) -> Result<(), Error> {
        let previous = std::mem::replace(&mut self.preparing_image_consumer, true);
        let result = self.refresh_gpu_texture_sources_inner(runtime);
        self.preparing_image_consumer = previous;
        result
    }

    fn refresh_gpu_texture_sources_inner(&mut self, runtime: &Runtime) -> Result<(), Error> {
        if self.texture_cache.source_revision == self.pools.source_revision() {
            return Ok(());
        }
        let prepared: Vec<_> = self
            .operation_textures
            .snapshot()
            .into_iter()
            .filter(|serial| {
                self.operation_textures.view_prepared(*serial)
                    && self
                        .textures
                        .get(serial)
                        .is_some_and(|t| t.gpu_source.is_some())
            })
            .collect();
        for serial in prepared {
            let definition = runtime.textures.get(&serial).ok_or(Error::Object(serial))?;
            let desc = definition.desc;
            let geometry = layout::layout(&desc).map_err(texture_error)?;
            if self.reuse_gpu_texture_source(runtime, serial, geometry.size)? {
                continue;
            }
            // Later stage/vertex inputs may have copied new bytes into this
            // source after an earlier image was prepared. Refresh the SAME
            // native image before any consuming operation, not stale bindings.
            let id = self.textures[&serial].id;
            self.prepare_texture_residency(runtime, serial, geometry.size)?;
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
            if !self.import_buffer_texture(runtime, serial, geometry, extent, info, astc, false)? {
                self.materialize_buffer_address(runtime, definition.storage, geometry.size)?;
                let source = self.prepare_texture_source(runtime, serial, geometry.size)?;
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
                let native = self.textures.get_mut(&serial).ok_or(Error::Argument)?;
                native.source = source.proof;
                native.gpu_source = None;
                if let Some(backing) = native.source_backing() {
                    self.texture_cache.source_backings.insert(serial, backing);
                } else {
                    self.texture_cache.source_backings.remove(&serial);
                }
            }
            if self.textures[&serial].id != id {
                return Err(
                    Error::Argument.context("prepared image source changed native identity")
                );
            }
        }
        self.texture_cache.source_revision = self.pools.source_revision();
        Ok(())
    }

    pub(in crate::native::replay::textures) fn cache_buffer_texture_source(
        &mut self,
        runtime: &Runtime,
        serial: u64,
        backing: Span,
        geometry: layout::Layout,
        extent: v::Extent3D,
        info: layout::FormatInfo,
        astc: bool,
        stamp: Option<::memory::CpuWriteStamp>,
    ) -> Result<(), Error> {
        let mut timing = crate::native::replay::phase_profile::Span::begin(
            "image-buffer-source",
            "buffer-owner",
        );
        timing.resource(serial, backing.size);
        let pool = self.pools.get(&backing.serial).ok_or(Error::Argument)?;
        let buffer = pool.id;
        timing.advance("read-protection");
        let scope = self.queued_input_scope.get_or_insert_with(Default::default);
        pool.shadow
            .protect_gpu_read(backing.offset, backing.size, scope)?;
        timing.advance("source-proof");
        let proof = self.gpu_texture_source_proof(runtime, backing, buffer, stamp)?;
        let desc = runtime
            .textures
            .get(&serial)
            .ok_or(Error::Object(serial))?
            .desc;
        timing.advance("gpu-conversion");
        self.upload_gpu_texture_storage(
            serial,
            self.textures[&serial].id,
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
        self.textures
            .get_mut(&serial)
            .ok_or(Error::Argument)?
            .next_image_generation()?;
        self.install_gpu_texture_source(runtime, serial, proof)?;
        super::super::traffic::resident_edge(
            self.gpu.recorded().ok_or(Error::Argument)?,
            backing.size,
        );
        report(false, serial, backing.size);
        Ok(())
    }

    fn gpu_texture_source_proof(
        &self,
        runtime: &Runtime,
        backing: Span,
        buffer: u64,
        stamp: Option<::memory::CpuWriteStamp>,
    ) -> Result<Proof, Error> {
        Ok(Proof {
            backing,
            buffer,
            native_version: runtime.native_content_version(
                backing.serial,
                backing.offset,
                backing.size,
            )?,
            input_copies: self.gpu_source_copies(backing)?,
            stamp,
            exported: false,
        })
    }

    fn install_gpu_texture_source(
        &mut self,
        runtime: &Runtime,
        serial: u64,
        proof: Proof,
    ) -> Result<(), Error> {
        let backing = proof.backing;
        let native = self.textures.get_mut(&serial).ok_or(Error::Argument)?;
        self.texture_cache.canonical_bytes -= native.canonical_bytes;
        native.canonical_bytes = 0;
        native
            .shadow
            .lock()
            .map_err(|_| Error::Argument)?
            .replace(Default::default(), 0);
        native.source = None;
        native.resident = None;
        native.gpu_source = Some(proof);
        self.texture_residents.remove(&serial);
        runtime.track_resident_texture(serial, None)?;
        self.texture_cache.source_backings.insert(serial, backing);
        Ok(())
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
