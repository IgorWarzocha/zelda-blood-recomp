//! Reuse uploaded sources with ordered canonical GPU mutation observation,
//! plus native CPU write observation whenever CPU bytes can address backing.
use super::*;
use crate::native::DeviceSession;
use crate::native::virtual_pool::Span;
use std::sync::atomic::{AtomicBool, Ordering};
mod boundary;
mod captures;
mod writer;
pub(in crate::native::replay::textures) use boundary::Cohort;
pub(super) mod gpu;
pub(in crate::native::replay::textures) use captures::Captures;

#[derive(Clone)]
pub(super) struct Proof {
    backing: Span,
    gpu_version: u64,
    texels_only: bool,
    // None is constructed only for CPU-invisible physical storage, never for
    // an untracked CPU mapping.
    pub(super) stamp: Option<::memory::CpuWriteStamp>,
}

impl Proof {
    pub(super) fn retained_version(&self) -> u64 {
        self.gpu_version
    }
    pub(super) fn backing(&self) -> Span {
        self.backing
    }

    pub(super) fn traffic_key(&self) -> Option<super::traffic::Content> {
        (!self.texels_only && self.backing.cpu_address.is_none()).then_some(
            super::traffic::Content {
                serial: self.backing.serial,
                offset: self.backing.offset,
                size: self.backing.size,
                version: self.gpu_version,
            },
        )
    }

    fn unchanged(
        &self,
        runtime: &DeviceSession,
        backing: Span,
        gpu_version: u64,
        observation: &mut ::memory::CpuWriteObservation,
    ) -> Result<bool, Error> {
        let old = self.backing;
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
        ) || self.gpu_version != gpu_version
        {
            return Ok(false);
        }
        match (backing.cpu_address, &self.stamp) {
            (None, None) => Ok(true),
            (Some(address), Some(stamp)) => runtime
                .shared
                .memory
                .lock()
                .map_err(|_| Error::Argument)?
                .cpu_write_unchanged_observed(stamp, observation)
                .map_err(|error| {
                    Error::Memory {
                        address,
                        size: backing.size as usize,
                    }
                    .context(format!("texture CPU source watch: {error:?}"))
                }),
            _ => Ok(false),
        }
    }

    fn acquire(
        runtime: &DeviceSession,
        backing: Span,
        gpu_version: u64,
    ) -> Result<Option<Self>, Error> {
        let stamp = if let Some(address) = backing.cpu_address {
            let stamp = runtime
                .shared
                .memory
                .lock()
                .map_err(|_| Error::Argument)?
                .cpu_write_stamp(::memory::GuestAddr::new(address), backing.size)
                .map_err(|error| {
                    Error::Memory {
                        address,
                        size: backing.size as usize,
                    }
                    .context(format!("texture CPU source stamp: {error:?}"))
                })?;
            if stamp.is_none() {
                static REPORTED: AtomicBool = AtomicBool::new(false);
                if !REPORTED.swap(true, Ordering::Relaxed) {
                    eprintln!(
                        "nvn: texture source eager fallback: native CPU write coverage unavailable"
                    );
                }
                return Ok(None);
            }
            stamp
        } else {
            None
        };
        Ok(Some(Self {
            backing,
            gpu_version,
            texels_only: false,
            stamp,
        }))
    }

    pub(super) fn published(
        backing: Span,
        gpu_version: u64,
        stamp: Option<::memory::CpuWriteStamp>,
    ) -> Option<Self> {
        // An unobserved CPU mapping cannot prove an image still matches RAM.
        if backing.cpu_address.is_some() && stamp.is_none() {
            return None;
        }
        Some(Self {
            backing,
            gpu_version,
            texels_only: false,
            stamp,
        })
    }
}

#[derive(Default)]
pub(super) struct Prepared {
    pub(super) proof: Option<Proof>,
    pub(super) bytes: Option<std::sync::Arc<Vec<u8>>>,
}

#[derive(Clone, Copy)]
pub(super) struct PaddingBoundary {
    pub(super) backing: Span,
    pub(super) mapping: u64,
}

impl PaddingBoundary {
    pub(super) fn validate(self, backing: Span, mapping: u64) -> Result<(), Error> {
        if self.mapping != mapping
            || (self.backing.serial, self.backing.offset, self.backing.size)
                != (backing.serial, backing.offset, backing.size)
            || backing.cpu_address.is_some()
        {
            return Err(Error::Argument.context("texture padding route lost original mapping"));
        }
        Ok(())
    }
}

/// One alias search has one immutable physical consumer boundary. Its canonical
/// writer gates do not depend on which historical image supplies the pixels.
pub(super) struct AliasSource<'a> {
    spans: &'a [Span],
    local: boundary::PhysicalSource,
    shared: Option<&'a mut boundary::PhysicalSource>,
}

impl<'a> AliasSource<'a> {
    pub(super) fn new(spans: &'a [Span]) -> Self {
        Self {
            spans,
            local: Default::default(),
            shared: None,
        }
    }

    pub(super) fn cohort(
        spans: &'a [Span],
        runtime: &DeviceSession,
        revision: u64,
        cohort: &'a mut Cohort,
    ) -> Self {
        let shared = match spans {
            [backing] => Some(cohort.source(runtime, revision, *backing)),
            _ => None,
        };
        Self {
            spans,
            local: Default::default(),
            shared,
        }
    }

    fn state(&mut self) -> &mut boundary::PhysicalSource {
        self.shared.as_deref_mut().unwrap_or(&mut self.local)
    }

    pub(super) fn spans(&self) -> &'a [Span] {
        self.spans
    }
}

impl Executor {
    /// A read-only native image with no image-owner transition can reuse its
    /// source before canonical preparation, but only after every live writer
    /// domain and the original physical/CPU proof have been checked.
    pub(super) fn reuse_sampled_source(
        &mut self,
        runtime: &DeviceSession,
        serial: u64,
        definition: &crate::native::texture::Texture,
        size: u64,
    ) -> Result<bool, Error> {
        let Some(native) = self.memory.images.get(&serial) else {
            return Ok(false);
        };
        if (native.source.is_none() && native.gpu_source.is_none())
            || native.resident.is_some()
            || native.progress.pending()
        {
            return Ok(false);
        }
        self.memory.pools.ensure_healthy(runtime)?;
        let spans = definition.spans(runtime, size)?;
        runtime.counter_span_dependency(&spans)?;
        self.reuse_sampled_source_spans(runtime, serial, &mut AliasSource::new(&spans))
    }

    pub(super) fn reuse_sampled_source_spans(
        &mut self,
        runtime: &DeviceSession,
        serial: u64,
        search: &mut AliasSource<'_>,
    ) -> Result<bool, Error> {
        let spans = search.spans;
        if self.reuse_gpu_texture_source_search(runtime, serial, search)? {
            return Ok(true);
        }
        let Some(native) = self.memory.images.get(&serial) else {
            return Ok(false);
        };
        if native.source.is_none() || native.resident.is_some() || native.progress.pending() {
            return Ok(false);
        }
        let [backing] = spans else {
            return Ok(false);
        };
        // Canonical versions alone cannot describe recorded, unpublished image
        // writes. Consult the real reservation, buffer and resident registries.
        let canonical = if let Some(canonical) = search.state().canonical {
            canonical
        } else {
            let canonical = runtime.previous_span_epoch(spans)?.is_none()
                && self.memory.pools.pending_epoch(spans, None)?.is_none()
                && !self.memory.backings.has_overlap(spans);
            search.state().canonical = Some(canonical);
            canonical
        };
        if !canonical {
            return Ok(false);
        }
        self.sync_source_observation(runtime);
        let proof = self.memory.images[&serial].source.as_ref().unwrap();
        proof.unchanged(
            runtime,
            *backing,
            runtime.texture_source_version(backing.serial, backing.offset, backing.size)?,
            &mut self.source_observation,
        )
    }

    pub(in crate::native) fn begin_source_observation(&mut self, runtime: &DeviceSession) {
        self.source_observation = Default::default();
        self.source_epoch = runtime.source_publication_epoch();
    }
    pub(in crate::native::replay) fn sync_source_observation(&mut self, runtime: &DeviceSession) {
        if self.source_epoch != runtime.source_publication_epoch() {
            self.begin_source_observation(runtime);
        }
    }
    pub(super) fn prepare_texture_source(
        &mut self,
        runtime: &DeviceSession,
        serial: u64,
        size: u64,
    ) -> Result<Prepared, Error> {
        self.prepare_texture_source_inner(runtime, serial, size, None)
    }

    pub(super) fn prepare_padding_independent_source(
        &mut self,
        runtime: &DeviceSession,
        serial: u64,
        size: u64,
        boundary: PaddingBoundary,
    ) -> Result<Prepared, Error> {
        self.prepare_texture_source_inner(runtime, serial, size, Some(boundary))
    }

    fn prepare_texture_source_inner(
        &mut self,
        runtime: &DeviceSession,
        serial: u64,
        size: u64,
        padding: Option<PaddingBoundary>,
    ) -> Result<Prepared, Error> {
        self.sync_source_observation(runtime);
        let texture = self
            .texture_definition(runtime, serial)
            .ok_or(Error::Object(serial))?;
        let spans = texture.spans(runtime, size)?;
        runtime.counter_span_dependency(&spans)?;
        let previous = self
            .memory
            .images
            .get_mut(&serial)
            .and_then(|texture| texture.source.take());
        let [backing] = &spans[..] else {
            if padding.is_some() {
                return Err(
                    Error::Argument.context("texture padding route lost contiguous mapping")
                );
            }
            let bytes = std::sync::Arc::new(runtime.gpu_read(texture.storage, size as usize)?);
            return Ok(Prepared {
                proof: None,
                bytes: Some(bytes),
            });
        };
        if let Some(boundary) = padding {
            boundary.validate(
                *backing,
                runtime
                    .pool_catalog()?
                    .mapping_version(&[(texture.storage, size)])?,
            )?;
        }
        let gpu_version =
            runtime.texture_source_version(backing.serial, backing.offset, backing.size)?;
        if let Some(previous) = &previous
            && previous.unchanged(runtime, *backing, gpu_version, &mut self.source_observation)?
        {
            return Ok(Prepared {
                proof: Some(previous.clone()),
                bytes: None,
            });
        }
        self.memory
            .cache
            .captures
            .proof_miss(previous.as_ref(), *backing, gpu_version);
        let baseline = if let Some(texture) = self.memory.images.get(&serial) {
            texture
                .shadow
                .lock()
                .map_err(|_| Error::Argument)?
                .bytes
                .clone()
        } else {
            Default::default()
        };
        let snapshot = if let Some(boundary) = padding {
            self.capture_padding_independent_bytes(
                runtime,
                texture.storage,
                size,
                baseline,
                boundary,
            )?
        } else {
            self.capture_texture_source(runtime, texture.storage, size, baseline)?
        };
        let mut proof = snapshot.proof;
        if let Some(proof) = &mut proof {
            proof.texels_only = padding.is_some();
        }
        Ok(Prepared {
            proof,
            bytes: Some(snapshot.bytes),
        })
    }
}
