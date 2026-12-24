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
    pub banks: &'a Banks<'a>,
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
    pub retain_storage: bool,
    pub read_prefixes: [u64; n::CBUF_COUNT],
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
    pub artifact: Arc<n::Artifact>,
    graphics_request: Option<GraphicsRequestLink>,
    pub rate_selector: nvn::graphics::rate_palette::Selector,
    pub layout: Arc<[BindingLayout]>,
    pub indirect_driver: Option<PhysicalSlice>,
    pub driver_copy_words: u8,
    pub indirect_first_group: Option<PhysicalSlice>,
    pub subgroup32: bool,
    pub(super) scene: Option<Box<scene::Original>>,
    pub(super) scene_origin_reader: bool,
}

impl StagePacket {
    pub fn graphics_request(&self) -> Option<&GraphicsRequestLink> {
        self.graphics_request.as_ref()
    }

    pub fn scene_images(&self) -> &[SceneSlot] {
        self.scene.as_deref().map_or(&[], |scene| &scene.slots)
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
                if let Some(addr) = self.entries[i]
                    .span
                    .address(device, range.address, range.size)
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

    fn resolve(&mut self, device: &Device, range: Range) -> Result<u64, nvn::Error> {
        if let Some(address) = self.address(device, range) {
            return Ok(address);
        }
        let slice = device.binding(range.address, range.size)?;
        if let Some(span) = slice.binding_span() {
            self.remember(span);
        }
        Ok(slice.address())
    }

    fn remember(&mut self, span: nvn::BindingSpan) {
        let start = span.start();
        let end = span.end();
        if let Some(pos) = self
            .entries
            .iter()
            .position(|e| e.start == start && e.end == end)
        {
            self.entries[pos].span = span;
            if pos != 0 {
                self.entries[..=pos].rotate_right(1);
            }
            return;
        }
        if self.entries.len() >= SPAN_CACHE_LEN {
            self.entries.pop();
        }
        self.entries.insert(0, SpanEntry { start, end, span });
    }
}

thread_local! {
    static THREAD_SPANS: std::cell::RefCell<ThreadSpans> =
        const { std::cell::RefCell::new(ThreadSpans::new()) };
}

// Only carry successful resolutions through this stage's admitted mapping
// cut. A miss is not a fault here: materialization still resolves it at the
// original bank position and checks fragmented mappings in order.
pub(super) fn user_banks_qualified(
    banks: &mut Banks<'_>,
    extents: &[(u8, u32)],
    device: &Device,
) -> u32 {
    THREAD_SPANS.with(|cell| {
        let mut cache = cell.borrow_mut();
        cache.ensure_device(device);
        let mut mask = 0u32;
        for &(slot, min_bytes) in extents {
            let valid = match &mut banks.banks[usize::from(slot)] {
                Bank::Guest { range, resolved } => {
                    if range.address == 0
                        || range.size < u64::from(min_bytes)
                        || !range.address.is_multiple_of(4)
                    {
                        continue;
                    }
                    if resolved.is_none() {
                        *resolved = cache.resolve(device, *range).ok();
                    }
                    resolved.is_some_and(|addr| addr.is_multiple_of(4))
                }
                Bank::Bytes(payload) => payload.len() >= min_bytes as usize,
                Bank::Source { len, .. } => *len >= min_bytes as usize,
                Bank::Empty => false,
            };
            if valid {
                mask |= 1u32 << slot;
            }
        }
        mask
    })
}

pub(super) fn read_prefixes(uses: &[n::ConstantUse]) -> [u64; n::CBUF_COUNT] {
    let mut zb_uses: SmallVec<[blood_ffi::shader_banks::ConstantUse; 16]> =
        SmallVec::with_capacity(uses.len());
    for u in uses {
        zb_uses.push(blood_ffi::shader_banks::ConstantUse {
            bank: u.bank,
            indexed: u8::from(u.indexed),
            _pad: 0,
            minimum_bytes: u.minimum_bytes,
        });
    }
    let mut prefixes = [0u64; n::CBUF_COUNT];
    blood_ffi::shader_banks::read_prefixes(&zb_uses, &mut prefixes);
    prefixes
}

#[inline]
fn ssbo_hint_from_window(
    w: &roots::Window,
    phys: u64,
    pt_limit: u64,
) -> Option<blood_ffi::shader_banks::SsboHint> {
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
    Some(blood_ffi::shader_banks::SsboHint {
        guest,
        phys,
        bytes: bytes as u32,
        access: w.access as u16,
        slot: w.ssbo_slot,
        _pad: 0,
    })
}

#[inline(always)]
fn root_inputs_and_consts(
    state: &n::RootState,
) -> (
    blood_ffi::shader_banks::RootInputs,
    [blood_ffi::shader_banks::ConstantBank; n::CBUF_COUNT],
) {
    let mut zb_consts = [blood_ffi::shader_banks::ConstantBank::default(); n::CBUF_COUNT];
    for (d, s) in zb_consts.iter_mut().zip(state.constants.iter()) {
        d.address = s.address;
        d.bytes = s.bytes;
        d.flags = s.flags;
    }
    let root_inp = blood_ffi::shader_banks::RootInputs {
        flags: state.flags,
        memory_count: state.memory_count,
        memory_address: state.memory_address,
        image_count: state.image_count,
        alpha_reference: state.alpha_reference,
        image_address: state.image_address,
        fault_address: state.fault_address,
        hint_address: state.hint_address,
        query_address: state.query_address,
        tic_meta: state.tic_meta,
        tsc_policy: state.tsc_policy,
        first_mesh_group: state.first_mesh_group,
        hint_count: state.hint_count,
        image_pool_base: state.image_pool_base,
        image_pool_count: state.image_pool_count,
        sampler_pool_base: state.sampler_pool_base,
        sampler_pool_count: state.sampler_pool_count,
    };
    (root_inp, zb_consts)
}

#[inline(always)]
fn words_as_bytes(words: &[u32]) -> &[u8] {
    // SAFETY: Every `u32` is initialized and alignment of `u8` is 1.
    unsafe { std::slice::from_raw_parts(words.as_ptr().cast::<u8>(), std::mem::size_of_val(words)) }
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
    let mut entries: SmallVec<[blood_ffi::shader_banks::StorageEntry; 16]> =
        SmallVec::with_capacity(storage.len());
    for s in *storage {
        entries.push(blood_ffi::shader_banks::StorageEntry {
            binding: s.binding,
            tic: s.tic,
        });
    }
    if input.runtime_directory {
        let zero = cache.zero_word(device)?;
        let zero_addr = zero.address();
        let mut bindings: SmallVec<[u32; 16]> =
            input.layout.iter().map(|row| row.binding).collect();
        let mut words: SmallVec<[u32; 68]> = SmallVec::new();
        words.resize((bindings.len() + 1) * 4, 0);
        let written = blood_ffi::shader_banks::pack_storage_dir_runtime(
            &mut bindings,
            &entries,
            zero_addr,
            &mut words,
        )
        .ok_or_else(|| fault("storage directory overflow"))?;
        let groups = u32::try_from(written / 4 - 1).map_err(fault)?;
        let slice = device
            .draw_operand_data(words_as_bytes(&words[..written]))
            .map_err(fault)?;
        let address = slice.address();
        retained.push(zero);
        retained.push(slice);
        Ok((address, groups + 1))
    } else {
        let mut words: SmallVec<[u32; 64]> = SmallVec::new();
        words.resize(entries.len() * 4, 0);
        let written = blood_ffi::shader_banks::pack_storage_dir_static(&mut entries, &mut words)
            .ok_or_else(|| fault("storage directory overflow"))?;
        let slice = device
            .draw_operand_data(words_as_bytes(&words[..written]))
            .map_err(fault)?;
        let address = slice.address();
        retained.push(slice);
        Ok((address, (written / 4) as u32))
    }
}

#[inline(always)]
fn encode_root_words_via_blood(state: &n::RootState) -> [u32; n::ROOT_WORDS] {
    let mut root_words = [0u32; n::ROOT_WORDS];
    let (root_inp, zb_consts) = root_inputs_and_consts(state);
    blood_ffi::shader_banks::encode_root_words(&root_inp, &zb_consts, &mut root_words);
    root_words
}

pub(super) fn materialize(
    input: &PacketInputs<'_>,
    cache: &NativeCache,
    device: &Device,
    packet: &mut nvn::ShaderPacket,
) -> Result<Arc<StagePacket>, BootFault> {
    let (fault_address, tagged) = device.fault_lane(&input.source.identity()).map_err(fault)?;
    let prefixes = input.read_prefixes;
    let driver_copy_words = input.driver_copy_words();
    let physical_driver_patch = input.physical_driver_patch(driver_copy_words);
    let extra_consumer = tagged || input.scene_origin_reader || input.scene_stage.is_some();

    let mut constants = [n::ConstantBank::default(); n::CBUF_COUNT];
    let retained = &mut packet.retained;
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
                if payload.is_empty() {
                    continue;
                }
                if slot == 0
                    && let Some((offset, size)) = physical_driver_patch
                {
                    let slice = if input.artifact.stage == n::Stage::Compute {
                        device.private_data(payload)
                    } else {
                        device.draw_operand_data(payload)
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
                    (native_prefix.min(payload.len() as u64) as usize).next_multiple_of(4)
                };
                let slice = nvn::DataPublication::publish_bytes(device, &payload[..prefix])
                    .map_err(fault)?;
                constants[slot] = immutable_constant(slice.address(), slice.size())?;
                if slot == 0 && input.scene_stage.is_some() {
                    scene_c0_slice = Some(slice.clone());
                }
                retained.push(slice);
            }
            Bank::Guest { range, .. } if range.address == 0 || range.size == 0 => {}
            Bank::Guest { range, resolved } => {
                let address = resolved.map(Ok).unwrap_or_else(|| {
                    THREAD_SPANS.with(|cell| {
                        let mut cache = cell.borrow_mut();
                        cache.ensure_device(device);
                        cache.resolve(device, *range)
                    })
                });
                match address {
                    Ok(addr) => constants[slot] = constant(addr, range.size)?,
                    Err(nvn::Error::Address(_)) => {}
                    Err(nvn::Error::DiscontiguousBinding) => {
                        if !device
                            .binding_parts(range.address, range.size)
                            .map_err(fault)?
                            .is_empty()
                        {
                            return Err(fault((
                                "fragmented NVN shader constant bank",
                                slot,
                                *range,
                            )));
                        }
                    }
                    Err(e) => return Err(fault(e)),
                }
            }
        }
    }

    let hints = &input.analysis.ssbo_hint_slots;
    let wants_ssbo_hints = !hints.is_empty() && !tagged;
    let pt_limit = u64::from(device.page_table_entries()) << 24;
    let mut dense_ssbos: SmallVec<[blood_ffi::shader_banks::SsboHint; 8]> = SmallVec::new();
    packet.storage_reads |= input.analysis.program.driver.storage_buffers != 0
        || !input.operands.windows.is_empty()
        || (input.analysis.global_access & n::ACCESS_READ != 0);
    packet.global_writes |= input.artifact.interface.global_access & n::ACCESS_WRITE != 0;

    if wants_ssbo_hints {
        THREAD_SPANS.with(|cell| {
            let mut cache = cell.borrow_mut();
            cache.ensure_device(device);
            for w in input.operands.windows {
                if w.ssbo_slot >= 16 {
                    continue;
                }
                let address = if input.retain_storage {
                    // A writing launch needs every declared physical window
                    // for sparse backing, not just the compiler's hint slots.
                    let slice = cache.bind(device, w.range).or_else(|| {
                        let slice = device.binding(w.range.address, w.range.size).ok()?;
                        if let Some(span) = slice.binding_span() {
                            cache.remember(span);
                        }
                        Some(slice)
                    });
                    let Some(slice) = slice else { continue };
                    let address = slice.address();
                    retained.push(slice);
                    address
                } else {
                    // As for guest CBUFs, the admitted map owns these reads
                    // during preparation and Device::unmap drains its uses.
                    if !hints.contains(&w.ssbo_slot) {
                        continue;
                    }
                    let Ok(address) = cache.resolve(device, w.range) else {
                        continue;
                    };
                    address
                };
                if let Some(hint) = ssbo_hint_from_window(w, address, pt_limit) {
                    dense_ssbos.push(hint);
                }
            }
        });
    }

    let image = build_storage_directory(input, cache, device, retained)?;
    let memory = (device.page_table_bda(), device.page_table_entries());
    let mut state = roots::state(constants, memory, image, 0, fault_address, input.words);

    let root = if input.patch_first_group {
        let mut hint_buf = [0u32; 16 * n::MEMORY_SPAN_WORDS];
        if wants_ssbo_hints
            && let Some(count) = blood_ffi::shader_banks::pack_ssbo_hints(
                &input.analysis.ssbo_hint_slots,
                &dense_ssbos,
                &mut hint_buf,
            )
        {
            let hint_words = &hint_buf[..count as usize * n::MEMORY_SPAN_WORDS];
            let slice =
                nvn::DataPublication::publish_words_slice(device, hint_words).map_err(fault)?;
            state.hint_address = slice.address();
            state.hint_count = count;
            retained.push(slice);
        }
        let root_words = encode_root_words_via_blood(&state);
        device
            .draw_operand_data(words_as_bytes(&root_words))
            .map_err(fault)?
    } else if wants_ssbo_hints && !dense_ssbos.is_empty() {
        let mut hint_buf = [0u32; 16 * n::MEMORY_SPAN_WORDS];
        let mut root_words = [0u32; n::ROOT_WORDS];
        let (root_inp, zb_consts) = root_inputs_and_consts(&state);
        let hint_count = blood_ffi::shader_banks::pack_hints_and_root_words(
            &input.analysis.ssbo_hint_slots,
            &dense_ssbos,
            &mut hint_buf,
            &root_inp,
            &zb_consts,
            &mut root_words,
        );
        if let Some(count) = hint_count {
            let hint_words = &hint_buf[..count as usize * n::MEMORY_SPAN_WORDS];
            nvn::DataPublication::publish_root_with_hints(
                device,
                root_words,
                hint_words,
                n::ROOT_HINTS_WORD as usize,
                n::ROOT_HINT_COUNT_WORD as usize,
                count,
            )
            .map_err(fault)?
        } else {
            nvn::DataPublication::publish_words_slice(device, &root_words).map_err(fault)?
        }
    } else {
        let root_words = encode_root_words_via_blood(&state);
        nvn::DataPublication::publish_words_slice(device, &root_words).map_err(fault)?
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
    packet.roots[input.artifact.stage.native_index()] = root.address();
    retained.push(root);
    if tagged {
        let sources = packet.diagnostic_sources.take();
        packet.diagnostic_sources = Some(
            sources
                .as_deref()
                .unwrap_or_default()
                .iter()
                .copied()
                .chain(std::iter::once(input.source.identity()))
                .collect(),
        );
    }
    let first_image = packet.storage_images.len();
    packet
        .storage_images
        .extend(input.operands.storage.iter().map(|s| StorageImageBinding {
            binding: s.binding,
            element: 0,
            view: s.view.clone(),
            write: s.write,
            overwrite: false,
        }));

    let scene = input.scene_stage.map(|stage| {
        let slots: Box<[SceneSlot]> = input
            .operands
            .scene_slots
            .map_or_else(|| Box::from([]), Box::from);
        scene::Original::retain(stage, input.operands.banks, slots, state, scene_c0_slice)
    });
    if let Some(scene) = &scene {
        scene.apply_pack_overwrites(&mut packet.storage_images[first_image..]);
    }

    let subgroup32 =
        super::startup::ShaderCaps::from(device.caps()).pins_artifact_subgroup32(&input.artifact);

    Ok(Arc::new(StagePacket {
        artifact: input.artifact.clone(),
        graphics_request: input.graphics_request.cloned(),
        rate_selector: input.rate_selector,
        layout: input.layout.clone(),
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
