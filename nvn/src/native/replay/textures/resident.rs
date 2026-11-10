//! GPU owners survive recording loans. CPU-visible images are snapshotted at
//! release and committed before guest readiness by default. The opt-in C fence
//! policy leaves large mapped images GPU-owned until a real canonical consumer;
//! native raw CPU loads of those images are an explicit experimental risk.
use super::*;
use crate::native::virtual_pool::Span;
use std::sync::atomic::{AtomicU32, Ordering};

fn c_texture_fence_policy() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| {
        let enabled = std::env::var("ZELDA_EXPERIMENT_C_TEXTURE_FENCE_POLICY")
            .is_ok_and(|value| value == "1");
        if enabled {
            eprintln!(
                "nvn: EXPERIMENT C texture fence policy: only mapped targets <=65536 bytes snapshot at ordinary release; larger targets retain GPU ownership until materialized; unhooked native CPU reads may see stale bytes"
            );
        }
        enabled
    })
}

fn eager(reason: u32, explanation: &str) {
    static REPORTED: AtomicU32 = AtomicU32::new(0);
    if REPORTED.fetch_or(reason, Ordering::Relaxed) & reason == 0 {
        eprintln!("nvn: texture residency eager fallback: {explanation}");
    }
}

pub(super) struct Resident {
    pub(super) backing: Span,
    pub(super) dirty: Vec<AttachedTexture>,
    pub(super) pending_writes: Vec<AttachedTexture>,
    pub(super) _dirty_lease: crate::texture_lifetime::Leases,
    pub(super) unsnapshotted: bool,
    force_snapshot: bool,
    cpu_stamp: Option<::memory::CpuWriteStamp>,
}

fn overlaps(a: u64, n: u64, b: u64, m: u64) -> bool {
    a < b.saturating_add(m) && b < a.saturating_add(n)
}

fn span_overlaps(a: &Span, b: &Span) -> bool {
    (a.serial == b.serial && overlaps(a.offset, a.size, b.offset, b.size))
        || a.cpu_address
            .zip(b.cpu_address)
            .is_some_and(|(x, y)| overlaps(x, a.size, y, b.size))
}

impl Executor {
    pub(in crate::native) fn has_dirty_textures(&self) -> bool {
        self.dirty_textures().next().is_some()
    }
    pub(in crate::native) fn has_dirty_texture_cpu_address(
        &self,
        address: u64,
        size: u64,
    ) -> Result<bool, Error> {
        if size == 0 {
            return Ok(false);
        }
        address.checked_add(size).ok_or(Error::Argument)?;
        Ok(self.texture_residents.iter().any(|serial| {
            self.textures[serial].resident.as_ref().is_some_and(|r| {
                !r.dirty.is_empty()
                    && r.backing
                        .cpu_address
                        .is_some_and(|base| overlaps(address, size, base, r.backing.size))
            })
        }))
    }

    pub(in crate::native) fn materialize_texture_address(
        &mut self,
        runtime: &Runtime,
        address: u64,
        size: u64,
    ) -> Result<(), Error> {
        runtime.counter_address_dependency(address, size)?;
        self.materialize_buffer_address(runtime, address, size)?;
        if size == 0 {
            return Ok(());
        }
        for span in runtime.gpu_spans(address, size)? {
            self.materialize_texture_span(runtime, span.serial, span.offset, span.size)?;
        }
        Ok(())
    }

    pub(in crate::native::replay) fn counter_destination_boundary(
        &mut self,
        runtime: &Runtime,
        address: u64,
    ) -> Result<(), Error> {
        let spans = runtime.gpu_spans(address, 16)?;
        let aliases: Vec<_> = self
            .texture_residents
            .iter()
            .copied()
            .filter(|serial| {
                self.textures[serial].resident.as_ref().is_some_and(|r| {
                    !r.dirty.is_empty() && spans.iter().any(|span| span_overlaps(&r.backing, span))
                })
            })
            .collect();
        for serial in aliases {
            let resident = self.textures[&serial].resident.as_ref().unwrap();
            if resident.backing.cpu_address.is_some() {
                if resident.unsnapshotted {
                    self.cpu_materialization_required = true;
                    self.textures
                        .get_mut(&serial)
                        .unwrap()
                        .resident
                        .as_mut()
                        .unwrap()
                        .force_snapshot = true;
                    return Err(Error::ReplayDependency(runtime.active_replay_epoch()?));
                }
                if let Some(epoch) = runtime.previous_span_epoch(&[resident.backing])? {
                    return Err(Error::ReplayDependency(epoch));
                }
            }
            // A real image/counter alias must transition canonical ownership.
            // Device-only images require this exact materialization, not a
            // global mapped-image drain at every unrelated report/reset.
            self.materialize_texture(runtime, serial)?;
        }
        // Earlier imported buffer writes are already ordered before the query
        // fence. Their completion publishes metadata before counter bytes;
        // they need no CPU materialization here.
        Ok(())
    }

    pub(in crate::native) fn dirty_textures(&self) -> impl Iterator<Item = u64> + '_ {
        self.texture_residents.iter().filter_map(|&serial| {
            self.textures[&serial]
                .resident
                .as_ref()
                .filter(|r| {
                    !r.dirty.is_empty()
                        && (r.backing.cpu_address.is_none()
                            || r.unsnapshotted
                            || self.textures[&serial].progress.pending())
                })
                .map(|_| serial)
        })
    }

    pub(in crate::native) fn mapped_dirty_textures(&self) -> Vec<u64> {
        self.texture_residents
            .iter()
            .copied()
            .filter(|serial| {
                self.textures[serial]
                    .resident
                    .as_ref()
                    .is_some_and(|r| r.backing.cpu_address.is_some() && !r.dirty.is_empty())
            })
            .collect()
    }

    pub(in crate::native) fn pending_readback_bytes(&self) -> u64 {
        // Resident dirtiness is not host staging. Internal recording budgets
        // must not force every GPU result through RAM merely because it is big.
        let images = self
            .recorded_image_writebacks
            .iter()
            .map(|w| w.retained_bytes())
            .chain(self.image_writebacks.iter().map(|w| w.retained_bytes()))
            .fold(0, u64::saturating_add);
        self.recorded_buffer_writebacks
            .iter()
            .map(|w| w.bytes)
            .chain(self.buffer_writebacks.iter().map(|w| w.retained_bytes()))
            .fold(images, u64::saturating_add)
    }

    pub(in crate::native) fn materialize_texture_span(
        &mut self,
        runtime: &Runtime,
        serial: u64,
        offset: u64,
        size: u64,
    ) -> Result<(), Error> {
        let requested = runtime.pool_catalog()?.storage_span(serial, offset, size)?;
        let owners: Vec<_> = self
            .texture_residents
            .iter()
            .filter_map(|&id| {
                self.textures[&id]
                    .resident
                    .as_ref()
                    .filter(|r| !r.dirty.is_empty() && span_overlaps(&r.backing, &requested))
                    .map(|_| id)
            })
            .collect();
        for owner in owners {
            self.materialize_texture(runtime, owner)?;
        }
        Ok(())
    }

    pub(in crate::native) fn materialize_textures(
        &mut self,
        runtime: &Runtime,
    ) -> Result<(), Error> {
        if !self.healthy() {
            return Err(Error::Renderer(vk::Error::Device));
        }
        let owners: Vec<_> = self.dirty_textures().collect();
        for owner in owners {
            self.materialize_texture(runtime, owner)?;
        }
        Ok(())
    }

    pub(in crate::native) fn materialize_texture(
        &mut self,
        runtime: &Runtime,
        serial: u64,
    ) -> Result<(), Error> {
        if !self.healthy() {
            return Err(Error::Renderer(vk::Error::Device));
        }
        self.begin_source_observation(runtime);
        let writes = self.textures[&serial]
            .resident
            .as_ref()
            .map(|r| r.pending_writes.clone())
            .unwrap_or_default();
        // Retain ownership on failure. Never claim visibility after a failed
        // download or retire an image whose only current bytes are on the GPU.
        if let Some(resident) = self.textures[&serial]
            .resident
            .as_ref()
            .filter(|r| !r.dirty.is_empty())
        {
            if runtime.replay_recording
                && resident.backing.cpu_address.is_some()
                && resident.unsnapshotted
            {
                self.cpu_materialization_required = true;
                self.textures
                    .get_mut(&serial)
                    .unwrap()
                    .resident
                    .as_mut()
                    .unwrap()
                    .force_snapshot = true;
                return Err(Error::ReplayDependency(runtime.active_replay_epoch()?));
            }
            if resident.backing.cpu_address.is_some() && !resident.unsnapshotted {
                if !runtime.canonical_completion {
                    runtime.wait_previous_writers(&[resident.backing])?;
                }
                if self.textures[&serial].progress.pending() {
                    return Err(Error::Argument);
                }
            } else {
                self.texture_writebacks(runtime, serial, &writes)?;
            }
        }
        if let Some(resident) = &mut self.textures.get_mut(&serial).unwrap().resident {
            resident.dirty.clear();
            resident.pending_writes.clear();
            resident._dirty_lease = Default::default();
            resident.unsnapshotted = false;
            resident.force_snapshot = false;
        }
        Ok(())
    }

    pub(super) fn prepare_texture_residency(
        &mut self,
        runtime: &Runtime,
        serial: u64,
        size: u64,
    ) -> Result<(), Error> {
        let texture = runtime.textures.get(&serial).ok_or(Error::Object(serial))?;
        // Incompatible aliases observe actual canonical bytes, never an image
        // copy guessed from matching dimensions or format names.
        let spans = runtime.gpu_spans(texture.storage, size)?;
        runtime.counter_span_dependency(&spans)?;
        let owners: Vec<_> = self
            .texture_residents
            .iter()
            .copied()
            .filter(|&owner| owner != serial)
            .collect();
        for owner in owners {
            let r = self.textures[&owner].resident.as_ref().unwrap();
            if spans.iter().any(|s| span_overlaps(s, &r.backing)) {
                self.materialize_texture(runtime, owner)?;
                self.textures.get_mut(&owner).unwrap().resident = None;
                self.texture_residents.remove(&owner);
            }
        }
        if let Some(r) = self.textures.get(&serial).and_then(|t| t.resident.as_ref()) {
            if spans.len() != 1
                || spans[0].serial != r.backing.serial
                || spans[0].offset != r.backing.offset
                || spans[0].size != r.backing.size
            {
                // Mapping changes must materialize before retiring old backing.
                // The lifecycle hook owns this invariant, not a guessed upload.
                if !r.dirty.is_empty() {
                    return Err(Error::Unsupported(
                        "dirty texture backing changed before visibility".into(),
                    ));
                }
                self.textures.get_mut(&serial).unwrap().resident = None;
                self.texture_residents.remove(&serial);
            }
        }
        Ok(())
    }

    pub(in crate::native) fn snapshot_mapped_textures(
        &mut self,
        runtime: &Runtime,
    ) -> Result<(), Error> {
        // Match vk_texture_write_back_small's default allocation-size policy,
        // not a claim that large targets cannot be read by native guest code.
        // A replay consumer that blocked for canonical bytes must bypass the
        // heuristic. CPU visibility loans materialize their actual range after
        // publishing this prefix; a prefix alone does not make large images
        // canonical. Never skip the image needed to resume a replay consumer.
        // A buffer consumer also sets cpu_materialization_required; it must
        // not accidentally download every unrelated large resident image.
        let small_only = c_texture_fence_policy();
        let owners: Vec<_> = self
            .texture_residents
            .iter()
            .copied()
            .filter(|serial| {
                self.textures[serial].resident.as_ref().is_some_and(|r| {
                    r.backing.cpu_address.is_some()
                        && r.unsnapshotted
                        && !r.dirty.is_empty()
                        && (!small_only || r.force_snapshot || r.backing.size <= 64 * 1024)
                })
            })
            .collect();
        for serial in owners {
            let writes = self.textures[&serial]
                .resident
                .as_ref()
                .unwrap()
                .pending_writes
                .clone();
            let task = self.queue_texture_writeback(runtime, serial, &writes)?;
            self.recorded_image_writebacks.push(task);
            self.textures
                .get_mut(&serial)
                .unwrap()
                .resident
                .as_mut()
                .unwrap()
                .unsnapshotted = false;
            self.textures
                .get_mut(&serial)
                .unwrap()
                .resident
                .as_mut()
                .unwrap()
                .force_snapshot = false;
            self.textures
                .get_mut(&serial)
                .unwrap()
                .resident
                .as_mut()
                .unwrap()
                .pending_writes
                .clear();
            self.textures
                .get_mut(&serial)
                .unwrap()
                .resident
                .as_mut()
                .unwrap()
                ._dirty_lease = Default::default();
        }
        Ok(())
    }

    pub(super) fn refresh_mapped_owner(
        &mut self,
        runtime: &Runtime,
        serial: u64,
    ) -> Result<(), Error> {
        self.sync_source_observation(runtime);
        let Some(resident) = self.textures.get(&serial).and_then(|t| t.resident.as_ref()) else {
            return Ok(());
        };
        let Some(stamp) = resident.cpu_stamp.clone() else {
            return Ok(());
        };
        let address = resident.backing.cpu_address.ok_or(Error::Argument)?;
        let size = resident.backing.size;
        let unsnapshotted = resident.unsnapshotted;
        let pending_writes = resident.pending_writes.clone();
        let progress = self.textures[&serial].progress.clone();
        let shadow = self.textures[&serial].shadow.clone();
        let mut memory = runtime.memory.lock().map_err(|_| Error::Argument)?;
        if memory
            .cpu_write_unchanged_observed(&stamp, &mut self.source_observation)
            .map_err(|_| Error::Argument)?
        {
            return Ok(());
        }
        // Page observations include neighbour/equal stores. Only declared GPU
        // texel bytes are conflicting; other CPU bytes need a source refresh.
        let next_stamp = memory
            .cpu_write_stamp_observed(
                ::memory::GuestAddr::new(address),
                size,
                &mut self.source_observation,
            )
            .map_err(|_| Error::Argument)?
            .ok_or(Error::Argument)?;
        drop(memory);
        let coverage = self.texture_write_coverage(runtime, serial, &pending_writes)?;
        let texture = runtime.textures.get(&serial).ok_or(Error::Object(serial))?;
        let baseline = shadow.lock().map_err(|_| Error::Argument)?;
        let current = runtime.gpu_read(
            texture.storage,
            usize::try_from(size).map_err(|_| Error::Argument)?,
        )?;
        if current.len() != baseline.bytes.len() {
            return Err(Error::Argument);
        }
        let changed = current != baseline.bytes;
        let pending = progress.pending() || unsnapshotted;
        let conflict = changed
            && pending
            && (progress.conflicts(&baseline.bytes, &current)?
                || coverage
                    .iter()
                    .any(|r| baseline.bytes[r.clone()] != current[r.clone()]));
        drop(baseline);
        if conflict {
            return Err(Error::ConcurrentWrite {
                address,
                size: size as usize,
            });
        }
        if changed {
            if pending {
                // This is a real CPU-source consumer, not an ordinary GPU
                // barrier. Preserve independent CPU bytes, finish its known
                // image owner, then upload the merged source before GPU reuse.
                eager(
                    64,
                    "independent CPU texture changes require a source refresh at this consumer",
                );
                self.materialize_texture(runtime, serial)?;
            }
            let texture = self.textures.get_mut(&serial).unwrap();
            texture.resident = None;
            texture.source = None;
            self.texture_residents.remove(&serial);
        } else {
            self.textures
                .get_mut(&serial)
                .unwrap()
                .resident
                .as_mut()
                .unwrap()
                .cpu_stamp = Some(next_stamp);
        }
        Ok(())
    }

    pub(super) fn stage_texture_residency(
        &mut self,
        runtime: &Runtime,
        serial: u64,
        size: u64,
    ) -> Result<(), Error> {
        if self.textures[&serial].resident.is_some() {
            return Ok(());
        }
        let texture = runtime.textures.get(&serial).ok_or(Error::Object(serial))?;
        let spans = runtime.gpu_spans(texture.storage, size)?;
        let [span] = spans.as_slice() else {
            eager(1, "noncontiguous backing");
            return Ok(());
        };
        if self.audit.enabled() {
            eager(32, "ordered audit readbacks enabled");
            return Ok(());
        }
        let cpu_stamp = if span.cpu_address.is_some() {
            let stamp = self.textures[&serial]
                .source
                .as_ref()
                .and_then(|p| p.stamp.clone());
            if stamp.is_none() {
                eager(4, "native CPU source observation unavailable");
                return Ok(());
            }
            stamp
        } else {
            None
        };
        // A previously prepared overlapping texture makes ownership ambiguous
        // within a single draw/dispatch (before either writer is reported).
        for &other in &self.operation_textures {
            if other == serial {
                continue;
            }
            let Some(other) = runtime.textures.get(&other) else {
                continue;
            };
            let Ok(other_layout) = layout::layout(&other.desc) else {
                continue;
            };
            let Ok(other_spans) = runtime.gpu_spans(other.storage, other_layout.size) else {
                continue;
            };
            if other_spans.iter().any(|s| span_overlaps(s, span)) {
                eager(16, "overlapping image ownership");
                return Ok(());
            }
        }
        self.textures.get_mut(&serial).unwrap().resident = Some(Resident {
            backing: *span,
            dirty: Vec::new(),
            pending_writes: Vec::new(),
            _dirty_lease: Default::default(),
            unsnapshotted: false,
            force_snapshot: false,
            cpu_stamp,
        });
        self.texture_residents.insert(serial);
        Ok(())
    }
}

impl Runtime {
    /// Opt-in C-sized fence writeback experiment; not a CPU coherency promise.
    pub fn experiment_c_texture_fence_policy(&self) -> bool {
        c_texture_fence_policy()
    }

    pub(in crate::native) fn submit_replay_prefix(
        &mut self,
        progress: &super::super::ReplayProgress,
    ) -> Result<(), Error> {
        let mut renderer = self.renderer.take().ok_or(Error::Argument)?;
        let release = renderer.cpu_release_required(progress);
        let result = (|| {
            if release {
                renderer.record_canonical_release(self, false)?;
            }
            renderer.finish_replay_recording()?;
            renderer.canonical_release_pending = release;
            renderer.cpu_materialization_required = false;
            renderer.cpu_buffer_reads.clear();
            Ok(())
        })();
        self.renderer = Some(renderer);
        result
    }
    pub(in crate::native) fn materialize_gpu_textures(
        &mut self,
        address: u64,
        size: u64,
    ) -> Result<(), Error> {
        if self.replay_in_flight() {
            return Err(Error::Unsupported(
                "texture materialization requires renderer admission".into(),
            ));
        }
        if let Some(mut renderer) = self.renderer.take() {
            let result = renderer.materialize_texture_address(self, address, size);
            self.renderer = Some(renderer);
            result?;
        }
        Ok(())
    }

    /// CPU reservations may cross pools or cover bytes outside any GPU mapping.
    pub(in crate::native) fn materialize_cpu_textures(
        &mut self,
        address: u64,
        size: u64,
    ) -> Result<(), Error> {
        if self.replay_in_flight() {
            return Err(Error::Unsupported(
                "texture materialization requires renderer admission".into(),
            ));
        }
        if size == 0 {
            return Ok(());
        }
        address.checked_add(size).ok_or(Error::Argument)?;
        if let Some(mut renderer) = self.renderer.take() {
            let owners: Vec<_> = renderer
                .texture_residents
                .iter()
                .copied()
                .filter(|serial| {
                    renderer.textures[serial]
                        .resident
                        .as_ref()
                        .is_some_and(|r| {
                            !r.dirty.is_empty()
                                && r.backing.cpu_address.is_some_and(|base| {
                                    overlaps(address, size, base, r.backing.size)
                                })
                        })
                })
                .collect();
            let result = owners
                .into_iter()
                .try_for_each(|serial| renderer.materialize_texture(self, serial));
            self.renderer = Some(renderer);
            result?;
        }
        Ok(())
    }

    /// Materialize only already executed writers; this never drains future jobs.
    /// Call before backing retirement/remapping and before shutdown drops GPU state.
    pub fn materialize_textures(&mut self) -> Result<(), Error> {
        if self.replay_in_flight() {
            return Err(Error::Unsupported(
                "texture materialization requires renderer admission".into(),
            ));
        }
        if let Some(mut renderer) = self.renderer.take() {
            let result = renderer.materialize_textures(self);
            self.renderer = Some(renderer);
            result?;
        }
        Ok(())
    }
}
