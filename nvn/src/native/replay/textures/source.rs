//! Reuse uploaded sources with ordered canonical GPU mutation observation,
//! plus native CPU write observation whenever CPU bytes can address backing.
use super::*;
use crate::native::virtual_pool::Span;
use std::sync::atomic::{AtomicBool, Ordering};

pub(super) struct Proof {
    backing: Span,
    gpu_version: u64,
    // None is constructed only for CPU-invisible physical storage, never for
    // an untracked CPU mapping.
    pub(super) stamp: Option<::memory::CpuWriteStamp>,
}

impl Proof {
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
            stamp,
        })
    }
}

#[derive(Default)]
pub(super) struct Prepared {
    pub(super) reuse: bool,
    pub(super) proof: Option<Proof>,
}

impl Executor {
    pub(in crate::native) fn begin_source_observation(&mut self, runtime: &Runtime) {
        self.source_observation = Default::default();
        self.source_epoch = runtime.source_publication_epoch();
    }
    pub(in crate::native::replay) fn sync_source_observation(&mut self, runtime: &Runtime) {
        if self.source_epoch != runtime.source_publication_epoch() {
            self.begin_source_observation(runtime);
        }
    }
    pub(super) fn prepare_texture_source(
        &mut self,
        runtime: &Runtime,
        serial: u64,
        size: u64,
    ) -> Result<Prepared, Error> {
        self.sync_source_observation(runtime);
        let texture = runtime.textures.get(&serial).ok_or(Error::Object(serial))?;
        let spans = runtime.gpu_spans(texture.storage, size)?;
        runtime.counter_span_dependency(&spans)?;
        let previous = self
            .textures
            .get_mut(&serial)
            .and_then(|texture| texture.source.take());
        let [backing] = spans.as_slice() else {
            return Ok(Prepared::default());
        };
        let address = backing.cpu_address.unwrap_or(texture.storage);
        let length = usize::try_from(size).map_err(|_| Error::Argument)?;
        let gpu_version =
            runtime.texture_source_version(backing.serial, backing.offset, backing.size)?;
        let mut memory = if backing.cpu_address.is_some() {
            Some(runtime.memory.lock().map_err(|_| Error::Memory {
                address,
                size: length,
            })?)
        } else {
            None
        };
        if let Some(previous) = previous {
            let old = previous.backing;
            // Description/geometry are immutable for this texture serial. The
            // exact current physical span additionally proves remap/lifetime.
            if old.serial == backing.serial
                && old.offset == backing.offset
                && old.size == backing.size
                && old.storage_size == backing.storage_size
                && old.cpu_address == backing.cpu_address
                && previous.gpu_version == gpu_version
                && match (&mut memory, &previous.stamp) {
                    (None, None) => true,
                    (Some(memory), Some(stamp)) => memory
                        .cpu_write_unchanged_observed(stamp, &mut self.source_observation)
                        .map_err(|error| {
                            Error::Memory {
                                address,
                                size: length,
                            }
                            .context(format!("texture CPU source watch: {error:?}"))
                        })?,
                    _ => false,
                }
            {
                return Ok(Prepared {
                    reuse: true,
                    proof: Some(previous),
                });
            }
        }
        // Capture BEFORE the source read/upload. Tracked stores stay visible
        // in this period; native writes are harvested at publication/acquire
        // boundaries, not a promise about unsynchronised concurrent stores.
        let stamp = if let Some(memory) = &mut memory {
            let stamp = memory
                .cpu_write_stamp_observed(
                    ::memory::GuestAddr::new(address),
                    size,
                    &mut self.source_observation,
                )
                .map_err(|error| {
                    Error::Memory {
                        address,
                        size: length,
                    }
                    .context(format!("texture CPU source stamp: {error:?}"))
                })?;
            let Some(stamp) = stamp else {
                static REPORTED: AtomicBool = AtomicBool::new(false);
                if !REPORTED.swap(true, Ordering::Relaxed) {
                    eprintln!(
                        "nvn: texture source eager fallback: native CPU write coverage unavailable"
                    );
                }
                return Ok(Prepared::default());
            };
            Some(stamp)
        } else {
            None
        };
        Ok(Prepared {
            reuse: false,
            proof: Some(Proof {
                backing: *backing,
                gpu_version,
                stamp,
            }),
        })
    }
}
