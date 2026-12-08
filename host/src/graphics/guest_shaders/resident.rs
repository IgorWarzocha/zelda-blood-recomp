//! Materialize captured stage operands directly onto ABI v5 BDA roots and global descriptor heaps.
use super::{banks::Bank, roots, *};
use nvn::Preparation as Device;
use nvn::{BindingLayout, PhysicalSlice, Pipeline, StorageImageBinding, TextureView};
use smallvec::SmallVec;
use std::collections::VecDeque;

mod cache;
pub(super) use cache::{NativeCache, StableCache};

/// Resolved image slot retained ONLY for the 5 authenticated FSR scene stages.
#[derive(Clone)]
pub(crate) struct SceneSlot {
    pub tic: u32,
    pub binding: u32,
    pub element: u32,
    pub storage: bool,
    pub write: bool,
    pub view: Option<TextureView>,
}

/// Captured storage-image binding for ABI v5 fixed-count compute storage slots.
#[derive(Clone)]
pub(super) struct CapturedStorage {
    pub binding: u32,
    pub tic: u32,
    pub write: bool,
    pub view: TextureView,
}

pub(super) struct Operands<'a> {
    pub banks: &'a Banks,
    pub windows: &'a [roots::Window],
    pub storage: &'a [CapturedStorage],
    pub scene_slots: Option<&'a [SceneSlot]>,
}

pub(super) struct PacketInputs<'a> {
    pub source: &'a Arc<n::Source>,
    pub analysis: &'a Arc<n::Analysis>,
    pub artifact: &'a Arc<n::Artifact>,
    pub layout: &'a Arc<[BindingLayout]>,
    pub graphics_request: Option<&'a GraphicsRequestLink>,
    pub rate_selector: nvn::graphics::rate_palette::Selector,
    pub runtime_directory: bool,
    pub scene_stage: Option<n::ScenePostprocessStage>,
    pub scene_origin_reader: bool,
    pub operands: &'a Operands<'a>,
    pub words: stages::RootWords,
    pub driver_patch: Option<(u64, u64)>,
    pub patch_first_group: bool,
    pub active_slots: u32,
}

impl PacketInputs<'_> {
    fn driver_copy_words(&self) -> u8 {
        let Some((offset, size)) = self.driver_patch else {
            return 0;
        };
        let full = match (offset, size) {
            (4, 12) if self.artifact.stage == n::Stage::Compute => {
                if let Some(stage) = self.scene_stage
                    && !scene::uses_indirect_driver_header(stage)
                {
                    return 0;
                }
                0b111
            }
            (0x8e0, 12) => 0b111,
            (0x8e0, 20) => 0b1111,
            (0x644, 4) => return u8::from(self.artifact.interface.first_instance_constant),
            _ => return u8::MAX,
        };
        let words = if offset == 4 {
            self.analysis.compute_group_reads
        } else {
            self.analysis.mesh_group_reads
        };
        words & full
    }

    fn physical_driver_patch(&self, words: u8) -> Option<(u64, u64)> {
        self.driver_patch.filter(|_| words != 0)
    }
}

pub(crate) struct StagePacket {
    pub diagnostic_source: Option<Arc<[u8; 32]>>,
    pub artifact: Arc<n::Artifact>,
    graphics_request: Option<GraphicsRequestLink>,
    pub rate_selector: nvn::graphics::rate_palette::Selector,
    pub root: u64,
    pub retained: SmallVec<[PhysicalSlice; 4]>,
    pub storage_reads: bool,
    pub layout: Arc<[BindingLayout]>,
    pub storage_images: SmallVec<[StorageImageBinding; 4]>,
    pub indirect_driver: Option<PhysicalSlice>,
    pub driver_copy_words: u8,
    pub indirect_first_group: Option<PhysicalSlice>,
    pub subgroup32: bool,
    pub(super) scene: Option<Box<scene::Original>>,
    pub(super) scene_origin_reader: bool,
}

impl StagePacket {
    pub fn has_scene(&self) -> bool {
        self.scene.is_some()
    }

    pub fn graphics_request(&self) -> Option<&GraphicsRequestLink> {
        self.graphics_request.as_ref()
    }

    pub fn scene_images(&self) -> &[SceneSlot] {
        self.scene.as_deref().map_or(&[], |scene| &scene.slots)
    }

    pub fn single_stage(&self) -> nvn::ShaderPacket {
        let mut roots = [0; n::STAGE_COUNT];
        roots[self.artifact.stage.native_index()] = self.root;
        nvn::ShaderPacket {
            diagnostic_sources: self
                .diagnostic_source
                .as_ref()
                .map(|source| Arc::from([**source])),
            roots,
            rate_palette_push: false,
            storage_images: self.storage_images.clone(),
            global_writes: self.artifact.interface.global_access & n::ACCESS_WRITE != 0,
            storage_reads: self.storage_reads,
            retained: self.retained.clone(),
        }
    }

    pub fn stage(&self) -> nvn::graphics::DeviceShaderStage<'_> {
        nvn::graphics::DeviceShaderStage {
            stage: graphics::stage_flags(self.artifact.stage),
            spirv: &self.artifact.spirv,
            specialization: &[],
            subgroup32: self.subgroup32,
            full_subgroups: self.artifact.interface.required_features.cooperative_matrix,
        }
    }
}

const SPAN_CACHE_LEN: usize = 32;

struct SpanEntry {
    start: u64,
    end: u64,
    span: nvn::BindingSpan,
    base_aligned_4: Option<bool>,
}

struct ThreadSpans {
    device_page_table: std::sync::Weak<nvn::PageTable>,
    entries: Vec<SpanEntry>,
}

impl ThreadSpans {
    const fn new() -> Self {
        Self {
            device_page_table: std::sync::Weak::new(),
            entries: Vec::new(),
        }
    }

    fn ensure_device(&mut self, device: &Device) {
        let pt = device.page_table();
        if std::ptr::eq(self.device_page_table.as_ptr(), Arc::as_ptr(pt)) {
            return;
        }
        self.entries.clear();
        self.device_page_table = Arc::downgrade(pt);
    }

    fn address(&mut self, device: &nvn::Preparation, range: Range) -> Option<u64> {
        let end = range.address.checked_add(range.size)?;
        let mut i = 0;
        while i < self.entries.len() {
            if range.address >= self.entries[i].start && end <= self.entries[i].end {
                if let Some(addr) = self.entries[i].span.address(device, range.address, range.size)
                {
                    if i != 0 {
                        self.entries[..=i].rotate_right(1);
                    }
                    return Some(addr);
                }
                self.entries.swap_remove(i);
                continue;
            }
            i += 1;
        }
        None
    }

    fn bind(&mut self, device: &nvn::Preparation, range: Range) -> Option<PhysicalSlice> {
        let end = range.address.checked_add(range.size)?;
        let mut i = 0;
        while i < self.entries.len() {
            if range.address >= self.entries[i].start && end <= self.entries[i].end {
                if let Some(slice) = self.entries[i].span.bind(device, range.address, range.size) {
                    if i != 0 {
                        self.entries[..=i].rotate_right(1);
                    }
                    return Some(slice);
                }
                self.entries.swap_remove(i);
                continue;
            }
            i += 1;
        }
        None
    }

    fn check_aligned_4(&mut self, device: &Device, range: Range) -> Option<bool> {
        let end = range.address.checked_add(range.size)?;
        let mut i = 0;
        while i < self.entries.len() {
            if range.address >= self.entries[i].start && end <= self.entries[i].end {
                if let Some(aligned) = self.entries[i].base_aligned_4 {
                    if self.entries[i].span.current(device) {
                        if i != 0 {
                            self.entries[..=i].rotate_right(1);
                        }
                        return Some(aligned && range.address.is_multiple_of(4));
                    }
                } else if let Some(slice) =
                    self.entries[i].span.bind(device, range.address, range.size)
                {
                    let base_aligned = slice.address().wrapping_sub(range.address) & 3 == 0;
                    self.entries[i].base_aligned_4 = Some(base_aligned);
                    let ok = slice.address().is_multiple_of(4);
                    if i != 0 {
                        self.entries[..=i].rotate_right(1);
                    }
                    return Some(ok);
                }
                self.entries.swap_remove(i);
                continue;
            }
            i += 1;
        }
        None
    }

    fn remember(&mut self, span: nvn::BindingSpan, base_aligned_4: Option<bool>) {
        let start = span.start();
        let end = span.end();
        if let Some(pos) = self
            .entries
            .iter()
            .position(|e| e.start == start && e.end == end)
        {
            self.entries[pos].span = span;
            if base_aligned_4.is_some() {
                self.entries[pos].base_aligned_4 = base_aligned_4;
            }
            if pos != 0 {
                self.entries[..=pos].rotate_right(1);
            }
            return;
        }
        if self.entries.len() >= SPAN_CACHE_LEN {
            self.entries.pop();
        }
        self.entries.insert(
            0,
            SpanEntry {
                start,
                end,
                span,
                base_aligned_4,
            },
        );
    }
}

thread_local! {
    static THREAD_SPANS: std::cell::RefCell<ThreadSpans> =
        const { std::cell::RefCell::new(ThreadSpans::new()) };
}

pub(super) fn user_banks_qualified(banks: &Banks, extents: &[(u8, u32)], device: &Device) -> u32 {
    if extents.is_empty() {
        return 0;
    }
    let mut mask = 0u32;
    let mut misses: SmallVec<[(u8, Range, u64); 6]> = SmallVec::new();
    THREAD_SPANS.with(|cell| {
        let mut cache = cell.borrow_mut();
        cache.ensure_device(device);
        for &(slot, min_bytes) in extents {
            let min = u64::from(min_bytes);
            match &banks.banks[usize::from(slot)] {
                Bank::Guest(range) => {
                    if range.address == 0 || range.size < min || !range.address.is_multiple_of(4) {
                        continue;
                    }
                    match cache.check_aligned_4(device, *range) {
                        Some(true) => mask |= 1u32 << slot,
                        Some(false) => {}
                        None => misses.push((slot, *range, min)),
                    }
                }
                Bank::Bytes(payload) => {
                    if payload.len() >= min_bytes as usize {
                        mask |= 1u32 << slot;
                    }
                }
                Bank::Source { len, .. } => {
                    if *len >= min_bytes as usize {
                        mask |= 1u32 << slot;
                    }
                }
                Bank::Empty => {}
            }
        }
    });
    if !misses.is_empty() {
        for (slot, range, min) in misses {
            if let Ok(slice) = device.binding(range.address, range.size) {
                let base_aligned = slice.address().wrapping_sub(range.address) & 3 == 0;
                if let Some(span) = slice.binding_span() {
                    THREAD_SPANS.with(|cell| {
                        let mut cache = cell.borrow_mut();
                        cache.ensure_device(device);
                        cache.remember(span, Some(base_aligned));
                    });
                }
                if slice.size() >= min && slice.address().is_multiple_of(4) {
                    mask |= 1u32 << slot;
                }
            }
        }
    }
    mask
}

fn read_prefixes(uses: &[n::ConstantUse]) -> [usize; n::CBUF_COUNT] {
    let mut prefixes = [0; n::CBUF_COUNT];
    for used in uses {
        let Some(prefix) = prefixes.get_mut(usize::from(used.bank)) else {
            continue;
        };
        *prefix = (*prefix).max(if used.indexed || used.minimum_bytes == 0 {
            usize::MAX
        } else {
            used.minimum_bytes as usize
        });
    }
    prefixes
}

fn upload_payload_prefix(
    payload: &banks::Payload,
    prefix: usize,
    device: &nvn::Preparation,
) -> Result<PhysicalSlice, BootFault> {
    match payload {
        banks::Payload::Dense(bytes) => {
            nvn::DataPublication::publish_bytes(device, &bytes[..prefix]).map_err(fault)
        }
        banks::Payload::Sparse { words, .. } => {
            if prefix <= 0x1000 {
                nvn::DataPublication::publish_zeroed_sparse(device, prefix, words).map_err(fault)
            } else {
                let dense = payload.dense();
                nvn::DataPublication::publish_bytes(device, &dense[..prefix]).map_err(fault)
            }
        }
    }
}

#[derive(Clone, Copy)]
struct CompactSsboHint {
    guest: u64,
    phys: u64,
    bytes: u32,
    access: u16,
    slot: u8,
}

impl CompactSsboHint {
    #[inline]
    fn from_window(w: &roots::Window, phys: u64, pt_limit: u64) -> Option<Self> {
        let guest = w.range.address;
        let bytes = w.range.size;
        if w.ssbo_slot >= 16
            || w.access == 0
            || guest == 0
            || phys == 0
            || bytes == 0
            || bytes > u64::from(u32::MAX)
            || (guest & 0xFFF) != (phys & 0xFFF)
            || guest.checked_add(bytes).is_none_or(|end| end > pt_limit)
            || phys.checked_add(bytes).is_none()
        {
            return None;
        }
        Some(Self {
            guest,
            phys,
            bytes: bytes as u32,
            access: w.access as u16,
            slot: w.ssbo_slot,
        })
    }
}

fn pack_ssbo_hints(
    slots: &[u8],
    dense: &[CompactSsboHint],
    out: &mut [u32; 16 * n::MEMORY_SPAN_WORDS],
) -> Option<u32> {
    if slots.is_empty() || dense.is_empty() {
        return None;
    }
    let count = slots.len().min(16);
    let mut any_valid = false;
    for (i, &slot) in slots[..count].iter().enumerate() {
        let at = i * n::MEMORY_SPAN_WORDS;
        let words = if let Some(h) = dense.iter().find(|h| h.slot == slot) {
            any_valid = true;
            n::MemorySpan {
                guest: h.guest,
                physical: h.phys,
                bytes: u64::from(h.bytes),
                access: u32::from(h.access),
            }
            .words()
        } else {
            [0u32; n::MEMORY_SPAN_WORDS]
        };
        out[at..at + n::MEMORY_SPAN_WORDS].copy_from_slice(&words);
    }
    any_valid.then_some(count as u32)
}

fn build_storage_directory(
    input: &PacketInputs<'_>,
    cache: &NativeCache,
    device: &Device,
    retained: &mut SmallVec<[PhysicalSlice; 4]>,
) -> Result<(u64, u32), BootFault> {
    let storage = &input.operands.storage;
    if storage.is_empty() {
        return Ok((0, 0));
    }
    if input.runtime_directory {
        let zero = cache.zero_word(device)?;
        let zero_addr = zero.address();
        let mut bindings: SmallVec<[u32; 16]> =
            input.layout.iter().map(|row| row.binding).collect();
        bindings.sort_unstable();
        bindings.dedup();
        let groups = u32::try_from(bindings.len()).map_err(fault)?;
        let mut words = Vec::with_capacity((bindings.len() + 1) * 4);
        words.extend_from_slice(&n::ImageMapSlice::prefix(groups));
        for &binding in &bindings {
            if let Some(entry) = storage.iter().find(|s| s.binding == binding) {
                words.extend_from_slice(
                    &n::ImageMapSlice {
                        base_handle: entry.tic,
                        table_len: 1,
                        address: zero_addr,
                    }
                    .words(),
                );
            } else {
                words.extend_from_slice(&[0; 4]);
            }
        }
        let slice = device
            .draw_operand_data(&roots::words(words))
            .map_err(fault)?;
        let address = slice.address();
        retained.push(zero);
        retained.push(slice);
        Ok((address, groups + 1))
    } else {
        let mut sorted: SmallVec<[(u32, u32); 4]> =
            storage.iter().map(|s| (s.binding, s.tic)).collect();
        sorted.sort_unstable_by_key(|&(binding, _)| binding);
        let mut words = Vec::with_capacity(sorted.len() * 4);
        for &(binding, tic) in &sorted {
            words.extend_from_slice(&[tic, binding, 0, 0]);
        }
        let slice = device
            .draw_operand_data(&roots::words(words))
            .map_err(fault)?;
        let address = slice.address();
        retained.push(slice);
        Ok((address, sorted.len() as u32))
    }
}

pub(super) fn materialize(
    input: &PacketInputs<'_>,
    cache: &NativeCache,
    device: &Device,
) -> Result<Arc<StagePacket>, BootFault> {
    let (fault_address, tagged) = device.fault_lane(&input.source.identity()).map_err(fault)?;
    let prefixes = read_prefixes(&input.artifact.interface.constants);
    let driver_copy_words = input.driver_copy_words();
    let physical_driver_patch = input.physical_driver_patch(driver_copy_words);
    let extra_consumer = tagged || input.scene_origin_reader || input.scene_stage.is_some();

    let mut constants = [n::ConstantBank::default(); n::CBUF_COUNT];
    let mut retained: SmallVec<[PhysicalSlice; 4]> = SmallVec::new();
    let mut indirect_driver = None;
    let mut scene_c0_slice = None;

    let mut active = input.active_slots;
    while active != 0 {
        let slot = active.trailing_zeros() as usize;
        active &= active - 1;
        let native_prefix = prefixes[slot];
        match &input.operands.banks.banks[slot] {
            Bank::Empty => {}
            Bank::Source { offset, len } => {
                let slice = cache.constant(input.source, *offset, *len, device)?;
                constants[slot] = immutable_constant(slice.address(), slice.size())?;
                retained.push(slice);
            }
            Bank::Bytes(payload) => {
                if payload.len() == 0 {
                    continue;
                }
                if slot == 0
                    && let Some((offset, size)) = physical_driver_patch
                {
                    let bytes = payload.dense();
                    let slice = if input.artifact.stage == n::Stage::Compute {
                        device.private_data(&bytes)
                    } else {
                        device.draw_operand_data(&bytes)
                    }
                    .map_err(fault)?;
                    indirect_driver = Some(slice.slice(offset, size).map_err(fault)?);
                    constants[0] =
                        if input.artifact.stage == n::Stage::Compute && (offset, size) == (4, 12) {
                            immutable_constant(slice.address(), slice.size())?
                        } else {
                            constant(slice.address(), slice.size())?
                        };
                    if input.scene_stage.is_some() {
                        scene_c0_slice = Some(slice.clone());
                    }
                    retained.push(slice);
                    continue;
                }
                if !extra_consumer && native_prefix == 0 {
                    continue;
                }
                let prefix = if extra_consumer {
                    payload.len()
                } else {
                    native_prefix.min(payload.len()).next_multiple_of(4)
                };
                let slice = upload_payload_prefix(payload, prefix, device)?;
                constants[slot] = immutable_constant(slice.address(), slice.size())?;
                if slot == 0 && input.scene_stage.is_some() {
                    scene_c0_slice = Some(slice.clone());
                }
                retained.push(slice);
            }
            Bank::Guest(range) if range.address == 0 || range.size == 0 => {}
            Bank::Guest(range) => {
                let addr = THREAD_SPANS.with(|cell| {
                    let mut cache = cell.borrow_mut();
                    cache.ensure_device(device);
                    cache.address(device, *range)
                });
                let addr = match addr {
                    Some(addr) => Some(addr),
                    None => match device.binding(range.address, range.size) {
                        Ok(slice) => {
                            let addr = slice.address();
                            if let Some(span) = slice.binding_span() {
                                THREAD_SPANS.with(|cell| {
                                    let mut cache = cell.borrow_mut();
                                    cache.ensure_device(device);
                                    cache.remember(span, None);
                                });
                            }
                            Some(addr)
                        }
                        Err(nvn::Error::Address(_)) => None,
                        Err(nvn::Error::DiscontiguousBinding) => {
                            let parts = device.binding_parts(range.address, range.size).map_err(fault)?;
                            if parts.is_empty() {
                                None
                            } else {
                                return Err(fault((
                                    "fragmented NVN shader constant bank",
                                    slot,
                                    *range,
                                )));
                            }
                        }
                        Err(e) => return Err(fault(e)),
                    },
                };
                if let Some(addr) = addr {
                    constants[slot] = constant(addr, range.size)?;
                }
            }
        }
    }

    let wants_ssbo_hints = !input.analysis.ssbo_hint_slots.is_empty() && !tagged;
    let pt_limit = u64::from(device.page_table_entries()) << 24;
    let mut dense_ssbos: SmallVec<[CompactSsboHint; 8]> = SmallVec::new();
    let mut storage_reads = input.analysis.program.driver.storage_buffers != 0
        || !input.operands.windows.is_empty()
        || (input.analysis.global_access & n::ACCESS_READ != 0);

    for w in input.operands.windows.iter() {
        storage_reads = true;
        if !wants_ssbo_hints || w.ssbo_slot >= 16 {
            continue;
        }
        let cached = THREAD_SPANS.with(|cell| {
            let mut cache = cell.borrow_mut();
            cache.ensure_device(device);
            cache.bind(device, w.range)
        });
        if let Some(slice) = cached {
            if let Some(hint) = CompactSsboHint::from_window(w, slice.address(), pt_limit) {
                dense_ssbos.push(hint);
            }
            retained.push(slice);
            continue;
        }
        if let Ok(slice) = device.binding(w.range.address, w.range.size) {
            if let Some(span) = slice.binding_span() {
                THREAD_SPANS.with(|cell| {
                    let mut cache = cell.borrow_mut();
                    cache.ensure_device(device);
                    cache.remember(span, None);
                });
            }
            if let Some(hint) = CompactSsboHint::from_window(w, slice.address(), pt_limit) {
                dense_ssbos.push(hint);
            }
            retained.push(slice);
        }
    }

    let image = build_storage_directory(input, cache, device, &mut retained)?;
    let memory = (device.page_table_bda(), device.page_table_entries());
    let mut state = roots::state(constants, memory, image, 0, fault_address, input.words);

    let mut hint_buf = [0u32; 16 * n::MEMORY_SPAN_WORDS];
    let hint_count = if wants_ssbo_hints {
        pack_ssbo_hints(&input.analysis.ssbo_hint_slots, &dense_ssbos, &mut hint_buf)
    } else {
        None
    };

    let root = if input.patch_first_group {
        if let Some(count) = hint_count {
            let hint_words = &hint_buf[..count as usize * n::MEMORY_SPAN_WORDS];
            let slice =
                nvn::DataPublication::publish_words_slice(device, hint_words).map_err(fault)?;
            state.hint_address = slice.address();
            state.hint_count = count;
            retained.push(slice);
        }
        device
            .draw_operand_data(&roots::words(state.words()))
            .map_err(fault)?
    } else if let Some(count) = hint_count {
        let hint_words = &hint_buf[..count as usize * n::MEMORY_SPAN_WORDS];
        nvn::DataPublication::publish_root_with_hints(
            device,
            state.words(),
            hint_words,
            n::ROOT_HINTS_WORD as usize,
            n::ROOT_HINT_COUNT_WORD as usize,
            count,
        )
        .map_err(fault)?
    } else {
        nvn::DataPublication::publish_words_slice(device, &state.words()).map_err(fault)?
    };

    if tagged {
        eprintln!(
            "nvn.fault_packet source={} page_table={:#x} l1={} declared={:x?}",
            super::startup::hex(input.source.identity()),
            memory.0,
            memory.1,
            input.operands.windows
        );
    }

    let indirect_first_group = input
        .patch_first_group
        .then(|| root.slice(83 * 4, 4))
        .transpose()
        .map_err(fault)?;
    let root_address = root.address();
    retained.push(root);

    let mut storage_images: SmallVec<[StorageImageBinding; 4]> = input
        .operands
        .storage
        .iter()
        .map(|s| StorageImageBinding {
            binding: s.binding,
            element: 0,
            view: s.view.clone(),
            write: s.write,
            overwrite: false,
        })
        .collect();

    let scene = input.scene_stage.map(|stage| {
        let slots: Box<[SceneSlot]> = input
            .operands
            .scene_slots
            .map_or_else(|| Box::from([]), Box::from);
        scene::Original::retain(
            stage,
            input.operands.banks,
            slots,
            state,
            scene_c0_slice,
        )
    });
    if let Some(scene) = &scene {
        scene.apply_pack_overwrites(&mut storage_images);
    }

    let subgroup32 = super::startup::ShaderCaps::from(device.caps()).pins_subgroup32(
        graphics::stage_flags(input.artifact.stage),
        input.artifact.local_size,
    );

    Ok(Arc::new(StagePacket {
        diagnostic_source: tagged.then(|| Arc::new(input.source.identity())),
        artifact: input.artifact.clone(),
        graphics_request: input.graphics_request.cloned(),
        rate_selector: input.rate_selector,
        root: root_address,
        retained,
        storage_reads,
        layout: input.layout.clone(),
        storage_images,
        indirect_driver,
        driver_copy_words,
        indirect_first_group,
        subgroup32,
        scene,
        scene_origin_reader: input.scene_origin_reader,
    }))
}

fn constant(address: u64, bytes: u64) -> Result<n::ConstantBank, BootFault> {
    Ok(n::ConstantBank {
        address,
        bytes: u32::try_from(bytes).map_err(fault)?,
        flags: n::ACCESS_READ,
    })
}

fn immutable_constant(address: u64, bytes: u64) -> Result<n::ConstantBank, BootFault> {
    let mut bank = constant(address, bytes)?;
    bank.flags |= n::CBUF_IMMUTABLE;
    Ok(bank)
}
