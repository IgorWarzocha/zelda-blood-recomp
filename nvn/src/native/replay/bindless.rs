//! Immutable native descriptor tables. Host reads only construct descriptors;
//! guest address arithmetic, lane selection, lookup and sampling remain GPU work.
mod cache;
mod refresh;
mod source;

use super::{
    Error, Executor, Range, Runtime,
    descriptors::nvn_stage,
    images::{ResolvedImage, ResolvedSampler},
};
use crate::{
    native::{texture_layout as layout, virtual_pool::Span},
    record::AttachedTexture,
};
use std::{
    collections::HashMap,
    sync::{Arc, atomic::Ordering},
};
use vk::graphics::ImageBinding;

/// Portable layout fact, independent of translator-assigned binding numbers.
#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub(super) struct Count {
    pub slot: i16,
    pub word: u16,
    pub sampler_type: u16,
    pub format: u8,
    pub separate: bool,
    pub count: u32,
}
impl Count {
    pub(super) fn matches(&self, r: &shader::Resource) -> bool {
        (
            self.slot,
            self.word,
            self.sampler_type,
            self.format,
            self.separate,
        ) == (r.slot, r.handle, r.sampler_type, r.format, r.separate)
    }
}
struct Source {
    range: Range,
    backing: Span,
    version: u64,
    stamp: Option<::memory::CpuWriteStamp>,
    buffer: u64,
    lead: u64,
    bytes: Vec<u8>,
    // One bounded source diff is shared by every typed material table. A table
    // older than this exact predecessor must use its ordinary full comparison.
    delta: Option<(std::sync::Weak<Source>, Vec<u32>)>,
}
struct Entry {
    attached: Option<AttachedTexture>,
    sampler: Option<u64>,
}
struct NativeMap {
    id: u64,
    bytes: u64,
}
struct Table {
    source: Arc<Source>,
    epoch: u64,
    pools: (
        Option<crate::record::DescriptorPoolRef>,
        Option<crate::record::DescriptorPoolRef>,
    ),
    map: Arc<NativeMap>,
    entries: Arc<[Entry]>,
    word_indices: Arc<[u32]>,
    handles: Arc<HashMap<u32, Option<u32>>>,
    _leases: crate::texture_lifetime::Leases,
}

/// Descriptor classification depends on the actual source and typed view,
/// not shader identity, guest UBO slot, or translator binding assignment.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
struct TableKey {
    address: u64,
    size: u64,
    sampler_type: u16,
    format: u8,
    separate: bool,
    byte_mask: u32,
    byte_residue: u32,
}

impl TableKey {
    fn new(range: Range, r: &shader::Resource) -> Self {
        Self {
            address: range.address,
            size: range.size,
            sampler_type: r.sampler_type,
            format: r.format,
            separate: r.separate,
            byte_mask: r.native_byte_mask,
            byte_residue: r.native_byte_residue,
        }
    }
}

#[derive(Default)]
pub(super) struct Tables {
    sources: HashMap<(u64, u64), Arc<Source>>,
    tables: HashMap<TableKey, Arc<Table>>,
    retired_sources: Vec<Arc<Source>>,
    retired_tables: Vec<Arc<Table>>,
    active: Vec<Arc<Table>>,
    image_writes: Vec<Span>,
    reads: u64,
    builds: u64,
    hits: u64,
    refreshes: u64,
    map_reuses: u64,
    shared_hits: u64,
    clock: u64,
    table_uses: HashMap<TableKey, u64>,
    source_uses: HashMap<(u64, u64), u64>,
    prepared: HashMap<(shader::CacheKey, u16), Arc<Table>>,
}

impl Executor {
    pub(super) fn begin_bindless_command(&mut self) {
        self.bindless.active.clear();
        self.bindless.image_writes.clear();
        self.bindless.prepared.clear();
    }

    pub(super) fn prepare_bindless(
        &mut self,
        runtime: &Runtime,
        shader: &shader::TranslatedShader,
        r: &shader::Resource,
    ) -> Result<(), Error> {
        let mut timing = super::phase_profile::Span::begin("bindless-table", "source-snapshot");
        if !self.gpu.native_bindless_supported() {
            return Err(Error::Unsupported("native bindless requires runtimeDescriptorArray, sampledImageArrayNonUniformIndexing and nullDescriptor".into()));
        }
        let stage = nvn_stage(shader.stage);
        let range = self.storage(runtime, r, stage)?;
        let source = self.bindless_source(runtime, range)?;
        timing.resource(source.backing.serial, range.size);
        timing.advance("table-cache");
        let binding = (shader.cache_key, r.binding);
        let key = TableKey::new(range, r);
        self.bindless.table_uses.insert(key, self.bindless.clock);
        let epoch = runtime.descriptor_epoch.load(Ordering::Acquire);
        let pools = (self.images.texture_pool, self.images.sampler_pool);
        if let Some(old) = self.bindless.tables.get(&key).cloned() {
            if old.epoch == epoch && old.pools == pools {
                if Arc::ptr_eq(&source, &old.source) {
                    self.bindless.prepared.insert(binding, old);
                    self.bindless.shared_hits += 1;
                    let n = self.bindless.shared_hits;
                    if n.is_power_of_two() {
                        eprintln!(
                            "nvn: semantic bindless table hits={n} cached_types={} builds={} refreshes={}; exact current source, descriptor epoch/pools and live image checks retained",
                            self.bindless.tables.len(),
                            self.bindless.builds,
                            self.bindless.refreshes
                        );
                    }
                    return Ok(());
                }
                if let Some(table) =
                    self.refresh_bindless_table(runtime, r, &old, source.clone())?
                {
                    self.bindless.retired_tables.push(old);
                    self.bindless.prepared.insert(binding, table.clone());
                    self.bindless.tables.insert(key, table);
                    self.collect_bindless()?;
                    return Ok(());
                }
            }
        }
        timing.advance("typed-handle-resolution");
        let mut entries = vec![Entry {
            attached: None,
            sampler: Some(self.unused_sampler(r.sampler_type & 0x400 != 0)?),
        }];
        let mut words = vec![0u32];
        let mut word_indices = vec![u32::MAX; source.bytes.len() / 4];
        // Source addresses remain distinct lookup keys, but repeated handles
        // share one typed descriptor. Large guest buffers often contain the
        // same handle at thousands of addresses (including zero-filled data).
        let mut handles: HashMap<u32, Option<u32>> = HashMap::new();
        let mut candidates = 0u64;
        let pool = self
            .images
            .texture_pool
            .ok_or_else(|| Error::Unsupported("native table has no texture pool".into()))?;
        let mut serials = Vec::new();
        let mut prepared_views: HashMap<u64, Vec<AttachedTexture>> = HashMap::new();
        for (word, bytes) in source.bytes.chunks_exact(4).enumerate() {
            if ((word as u32).wrapping_mul(4) & r.native_byte_mask) != r.native_byte_residue {
                continue;
            }
            candidates += 1;
            let raw_handle = u32::from_le_bytes(bytes.try_into().unwrap());
            if let Some(index) = handles.get(&raw_handle) {
                if let Some(index) = index {
                    words.extend([u32::try_from(word).map_err(|_| Error::Argument)?, *index]);
                    word_indices[word] = *index;
                }
                continue;
            }
            // Every validation rejection below remains a real lookup hole.
            // Cache that result too; never turn an invalid handle into null.
            handles.insert(raw_handle, None);
            let handle = u64::from(raw_handle);
            let texture_id = (handle & 0xfffff) as u32;
            if texture_id >= pool.count {
                continue;
            }
            let attached = runtime.texture_descriptor(pool, texture_id)?;
            if let Some(attached) = attached {
                let texture = runtime
                    .textures
                    .get(&attached.serial.value())
                    .ok_or(Error::Object(attached.serial.value()))?;
                let target = attached
                    .view
                    .filter(|v| v.set_target)
                    .map_or(texture.desc.target, |v| u32::from(v.target));
                let expected = if r.sampler_type & 0x100 != 0 { 4 } else { 1 };
                if target != expected || texture.desc.samples > 1 {
                    continue;
                }
                let format = attached
                    .view
                    .filter(|v| v.set_format)
                    .map_or(texture.desc.format, |v| u32::from(v.format));
                let info = layout::format_info(format).map_err(|e| {
                    Error::Unsupported(format!("native texture view format: {e:?}"))
                })?;
                let sampled_format = if attached
                    .view
                    .is_some_and(|v| v.set_depth_stencil_mode && v.depth_stencil_mode == 1)
                {
                    vk::graphics::api::Format::S8_UINT
                } else {
                    info.format
                };
                if super::answers::sampled_class(sampled_format)
                    != match r.sampled_class() {
                        shader::SampleClass::Float => 0,
                        shader::SampleClass::Sint => shader::TEX_SAMPLE_SINT,
                        shader::SampleClass::Uint => shader::TEX_SAMPLE_UINT,
                    }
                {
                    continue;
                }
                if r.sampler_type & 0x400 != 0
                    && (!info.depth
                        || attached
                            .view
                            .is_some_and(|v| v.set_depth_stencil_mode && v.depth_stencil_mode != 0))
                {
                    continue;
                }
                if !r.separate {
                    let Some(sampler_pool) = self.images.sampler_pool else {
                        continue;
                    };
                    let id = ((handle >> 20) & 0xfff) as u32;
                    if id >= sampler_pool.count {
                        continue;
                    }
                    let key = runtime.descriptor_key(sampler_pool, id)?;
                    if !matches!(
                        runtime.descriptors.get(&key).map(|r| r.value),
                        Some(crate::native::descriptor_slot::Value::Sampler(_))
                    ) {
                        continue;
                    }
                }
            } else {
                if handle != 0 {
                    continue;
                }
                // Only exact empty, unregistered zero descriptors are native
                // guest nulls. Other zero-looking metadata is a lookup hole.
                let key = runtime.descriptor_key(pool, 0)?;
                if runtime.descriptors.contains_key(&key)
                    || runtime
                        .gpu_read(pool.addr.value(), 32)?
                        .iter()
                        .any(|&b| b != 0)
                {
                    continue;
                }
            }
            let resolved = self.resolved_handle(runtime, shader, r, handle, false)?;
            let entry = match resolved {
                ResolvedImage::Null => Entry {
                    attached: None,
                    sampler: Some(self.unused_sampler(r.sampler_type & 0x400 != 0)?),
                },
                ResolvedImage::Registered(attached, sampler) => {
                    // Validate/prepare real typed native views before fixing the count.
                    let views = prepared_views.entry(attached.serial.value()).or_default();
                    if !views.contains(&attached) {
                        self.texture_view(runtime, attached, false)?;
                        views.push(attached);
                    }
                    let sampler = match sampler {
                        Some(ResolvedSampler::Registered(p)) => Some(self.sampler(p)?),
                        Some(ResolvedSampler::Unused) => return Err(Error::Argument),
                        None => None,
                    };
                    serials.push(attached.serial.value());
                    Entry {
                        attached: Some(attached),
                        sampler,
                    }
                }
            };
            let index = u32::try_from(entries.len()).map_err(|_| Error::Argument)?;
            words.extend([u32::try_from(word).map_err(|_| Error::Argument)?, index]);
            word_indices[word] = index;
            entries.push(entry);
            handles.insert(raw_handle, Some(index));
        }
        let count = u32::try_from(entries.len()).map_err(|_| Error::Argument)?;
        let mapped_words = u32::try_from((words.len() - 1) / 2).map_err(|_| Error::Argument)?;
        words[0] = mapped_words;
        self.bindless.builds += 1;
        if self.bindless.builds.is_power_of_two() {
            eprintln!(
                "nvn: native bindless typed table builds={} stage={:?} binding={} type={:#x} descriptors={count} mapped_words={mapped_words} unique_handles={} candidate_words={candidates} lookup_holes={} source_readbacks={} immutable_source_hits={}",
                self.bindless.builds,
                shader.stage,
                r.binding,
                r.sampler_type,
                handles.len(),
                candidates - u64::from(mapped_words),
                self.bindless.reads,
                self.bindless.hits
            );
        }
        if count > self.gpu.native_sampled_descriptor_limit() {
            return Err(Error::Unsupported(format!(
                "native bindless typed descriptors {count} exceed physical limit"
            )));
        }
        timing.advance("lookup-upload");
        let bytes: Vec<_> = words.iter().flat_map(|n| n.to_le_bytes()).collect();
        let map = self.id()?;
        self.gpu
            .create_snapshot_buffer(map, &bytes)
            .map_err(Error::Renderer)?;
        let table = Arc::new(Table {
            source,
            epoch,
            pools,
            map: Arc::new(NativeMap {
                id: map,
                bytes: bytes.len() as u64,
            }),
            entries: entries.into(),
            word_indices: word_indices.into(),
            handles: Arc::new(handles),
            _leases: self.texture_owners.lease(serials),
        });
        self.bindless.prepared.insert(binding, table.clone());
        if let Some(old) = self.bindless.tables.insert(key, table) {
            self.bindless.retired_tables.push(old);
        }
        self.collect_bindless()?;
        Ok(())
    }

    pub(super) fn bindless_counts(
        &self,
        shader: &shader::TranslatedShader,
    ) -> Result<Vec<Count>, Error> {
        shader
            .textures
            .iter()
            .filter(|r| r.native_table == 1)
            .map(|r| {
                let table = self
                    .bindless
                    .prepared
                    .get(&(shader.cache_key, r.binding))
                    .ok_or(Error::Argument)?;
                Ok(Count {
                    slot: r.slot,
                    word: r.handle,
                    sampler_type: r.sampler_type,
                    format: r.format,
                    separate: r.separate,
                    count: u32::try_from(table.entries.len()).map_err(|_| Error::Argument)?,
                })
            })
            .collect()
    }

    pub(super) fn bindless_map(
        &self,
        shader: &shader::TranslatedShader,
        r: &shader::Resource,
    ) -> Result<(u64, u64, u64), Error> {
        let table = self
            .bindless
            .prepared
            .get(&(shader.cache_key, r.native_view_binding))
            .ok_or(Error::Argument)?;
        Ok((table.map.id, 0, table.map.bytes))
    }

    pub(super) fn bindless_source_binding(
        &self,
        shader: &shader::TranslatedShader,
        r: &shader::Resource,
    ) -> Option<(u64, u64, u64)> {
        shader
            .textures
            .iter()
            .filter(|t| t.native_table == 1 && t.cbuf_slot == r.cbuf_slot && t.handle == r.handle)
            .find_map(|t| self.bindless.prepared.get(&(shader.cache_key, t.binding)))
            .map(|t| (t.source.buffer, 0, t.source.range.size + t.source.lead))
    }

    pub(super) fn bindless_images(
        &mut self,
        runtime: &Runtime,
        shader: &shader::TranslatedShader,
        r: &shader::Resource,
    ) -> Result<Vec<ImageBinding>, Error> {
        let table = self
            .bindless
            .prepared
            .get(&(shader.cache_key, r.binding))
            .cloned()
            .ok_or(Error::Argument)?;
        let mut out = Vec::with_capacity(table.entries.len());
        let mut refreshed: HashMap<u64, Vec<(AttachedTexture, u64)>> = HashMap::new();
        for (element, entry) in table.entries.iter().enumerate() {
            // Table reuse never skips current texture-content coherency.
            let view = if let Some(attached) = entry.attached {
                let views = refreshed.entry(attached.serial.value()).or_default();
                let id = if let Some((_, id)) = views.iter().find(|(a, _)| *a == attached) {
                    *id
                } else {
                    let id = self.texture_view(runtime, attached, false)?.0;
                    views.push((attached, id));
                    id
                };
                Some(id)
            } else {
                None
            };
            out.push(ImageBinding {
                binding: u32::from(r.binding),
                element: element as u32,
                view,
                sampler: entry.sampler,
            });
        }
        self.bindless.active.push(table);
        Ok(out)
    }

    pub(super) fn bindless_image_write(
        &mut self,
        runtime: &Runtime,
        attached: AttachedTexture,
    ) -> Result<(), Error> {
        if self.bindless.prepared.is_empty() {
            return Ok(());
        }
        let texture = runtime
            .textures
            .get(&attached.serial.value())
            .ok_or(Error::Object(attached.serial.value()))?;
        let size = layout::layout(&texture.desc)
            .map_err(|e| Error::Unsupported(format!("native table image write layout: {e:?}")))?
            .size;
        self.bindless
            .image_writes
            .extend(runtime.gpu_spans(texture.storage, size)?);
        Ok(())
    }

    pub(super) fn validate_bindless_writes(
        &self,
        written: &[(u64, u64, u64)],
    ) -> Result<(), Error> {
        for table in &self.bindless.active {
            let b = table.source.backing;
            for write in &self.bindless.image_writes {
                let same = write.serial == b.serial
                    && write.offset < b.offset + b.size
                    && b.offset < write.offset.saturating_add(write.size);
                let alias = write
                    .cpu_address
                    .zip(b.cpu_address)
                    .is_some_and(|(start, source)| {
                        start < source.saturating_add(b.size)
                            && source < start.saturating_add(write.size)
                    });
                if same || alias {
                    return Err(Error::Unsupported("command writes an image alias of its native bindless descriptor source; immutable source snapshot cannot represent same-command mutation".into()));
                }
            }
            for &(id, offset, size) in written {
                let Some(pool) = self.pools.values().find(|p| p.id == id) else {
                    continue;
                };
                let written = pool.shadow.span;
                let same_serial = written.serial == b.serial
                    && offset < b.offset + b.size
                    && b.offset < offset.saturating_add(size);
                let cpu_alias =
                    written
                        .cpu_address
                        .zip(b.cpu_address)
                        .is_some_and(|(base, source)| {
                            let start = base.saturating_add(offset);
                            start < source.saturating_add(b.size)
                                && source < start.saturating_add(size)
                        });
                if same_serial || cpu_alias {
                    return Err(Error::Unsupported("command writes its native bindless descriptor source; same-command source mutation has no immutable snapshot coherency path".into()));
                }
            }
        }
        Ok(())
    }

    pub(super) fn retain_bindless(&mut self) {
        for table in self.bindless.active.drain(..) {
            self.gpu.retain_until_complete(table);
        }
    }
}
