//! Resident native-address ABI. No guest address is used as a host pointer.
use super::*;
use rspirv2::core::operands::{Capability, Decoration, StorageClass};
use rspirv2::operand::IdRef;
use rspirv2::operand::LiteralInteger;
mod addressing;
mod arithmetic;
mod sampling;
use crate::interface::*;
mod atomic;
mod coherence;
mod constants;
mod copy;
mod faults;
mod float_controls;
mod global_access;
mod global_memory;
mod half;
mod image_access;
mod images;
mod integer_words;
mod matrix;
mod matrix_load;
mod memory;
mod mesh;
mod metadata;
mod packed_half;
mod page_table;
mod root_snapshot;
mod spans;
mod ssbo_direct;
mod stages;
mod texture_sampling;
mod uniform_broadcast;
mod vertex_stages;
mod warp;

#[derive(Clone, Copy)]
pub(super) struct FragmentOutput {
    pub variable: u32,
    pub register: u8,
    pub scalar: Scalar,
}

#[derive(Clone)]
pub(super) struct MatrixTileIds {
    pub bbase: Vec<u32>,
    pub bi_cols: Vec<[u32; 2]>,
    pub cbase: u32,
    pub ci_slots: [u32; 4],
}

#[derive(Clone)]
pub(super) struct MatrixLayoutIds {
    pub abase: Vec<u32>,
    pub ai_rows: Vec<[u32; 2]>,
    pub stride: u32,
    pub tiles: Vec<MatrixTileIds>,
}

pub(super) struct State {
    pub push: u32,
    pub uint64: u32,
    pub ptr32: u32,
    pub ptr64: u32,
    metadata: metadata::Readers,
    pub push64: u32,
    pub root: u32,
    root_snapshot: root_snapshot::Snapshot,
    cbuf_missing: [Option<u32>; CBUF_COUNT],
    constant_banks: u32,
    packed_half: bool,
    packed_half_used: bool,
    denorm_flush_32: bool,
    denorm_flush_used: bool,
    warp32: bool,
    /// Entry-block `R2UR` sites whose general-register source is invocation-uniform.
    uniform_r2ur: Vec<u32>,
    pub lo: u32,
    pub hi: u32,
    pub cb_result: u32,
    pub image_policy_result: u32,
    user_cbuf_end: u32,
    constant_loads: [Option<constants::Load>; 12],
    global_access: bool,
    global_writes: bool,
    readonly_constant_banks: u32,
    pub(super) qualified_constant_banks: u32,
    constant_domain: Option<constants::Domain>,
    matrix_loads: [Option<matrix_load::Load>; 2],
    page_table_lookup: Option<page_table::Lookup>,
    ssbo_hint_slots: Vec<u8>,
    ssbo_direct_targets: Vec<SsboDirectTarget>,
    ssbo_hints: Vec<ssbo_direct::SsboHintIds>,
    pub stage: usize,
    pub site: u32,
    pub instruction: Option<crate::instruction::Word>,
    pub uint8: u32,
    pub uint16: u32,
    pub ptr8: u32,
    pub ptr16: u32,
    pub local: u32,
    pub local_pointer: u32,
    pub local_bytes: u32,
    pub shared: u32,
    pub shared_pointer: u32,
    pub shared_bytes: u32,
    pub cas_seen: u32,
    pub cas_seen64: u32,
    pub fragment_outputs: Vec<FragmentOutput>,
    pub fragment_depth: Option<(u32, u8)>,
    pub fragment_mask: Option<(u32, u8)>,
    pub fragment_alpha: bool,
    pub alpha_test: bool,
    pub writes_rate: bool,
    mesh: Option<mesh::State>,
    matrix: Option<matrix::State>,
    matrix_layouts: Vec<MatrixLayoutIds>,
    pub(super) vertex_stage: Option<vertex_stages::State>,
    images: Vec<images::Declaration>,
    metadata_queries: Vec<u32>,
    samplers: Vec<images::Sampler>,
    image_cache: images::Cache,
    image_lookup_block: u32,
    image_lookup_cache: Vec<(u32, u32, bool, u32, Option<u32>)>,
    fault_reporting: bool,
    fault_capture: Option<faults::Writer>,
    fault_report: Option<faults::Reporter>,
    dynamic_texture_offsets: bool,
}

impl State {
    pub fn declare(
        module: &mut Module,
        guest: &Guest,
        insts: &[Inst],
        analysis: &Analysis,
        spec: &Specialization,
        uint: u32,
    ) -> Result<Self, Error> {
        if spec.fault_capture && !matches!(guest.stage, Stage::Compute | Stage::Fragment) {
            return Err(Error::Mode {
                index: 0,
                opcode: 0,
            });
        }
        let uint64 = module.type_int(64, 0);
        module.capability(Capability::Int8); // Int8
        module.capability(Capability::Int16); // Int16
        module.capability(Capability::StorageBuffer8BitAccess); // StorageBuffer8BitAccess
        module.extension("SPV_KHR_8bit_storage");
        module.capability(Capability::StorageBuffer16BitAccess); // StorageBuffer16BitAccess
        let uint8 = module.type_int(8, 0);
        let uint16 = module.type_int(16, 0);
        let ptr8 = module.type_pointer(StorageClass::PhysicalStorageBuffer, uint8);
        let ptr16 = module.type_pointer(StorageClass::PhysicalStorageBuffer, uint16);
        let ptr32 = module.type_pointer(StorageClass::PhysicalStorageBuffer, uint);
        let ptr64 = module.type_pointer(StorageClass::PhysicalStorageBuffer, uint64);
        let eight = module.constant(uint, STAGE_COUNT as u32);
        let array = module.type_array(uint64, eight);
        module.decorate(array, Decoration::ArrayStride(LiteralInteger(8)));
        let structure = module.type_struct(&[array]);
        module.decorate(structure, Decoration::Block);
        module.member_decorate(structure, 0, Decoration::Offset(LiteralInteger(0)));
        let push_ty = module.type_pointer(StorageClass::PushConstant, structure);
        let push64 = module.type_pointer(StorageClass::PushConstant, uint64);
        let push = module.variable(push_ty, StorageClass::PushConstant);
        let mut local_bytes = guest.info.local_bytes;
        for word in &guest.words {
            if matches!(word.opcode(), 0x387 | 0x983 | 0x987) {
                let width = word.bits(73, 3);
                let bytes = if width < 2 {
                    1
                } else if width < 4 {
                    2
                } else {
                    4 << (width - 4)
                };
                local_bytes = local_bytes.max(word.bits(40, 24).saturating_add(bytes));
            }
        }
        let shared_bytes = guest.info.shared_bytes;
        let local_words = module.constant(uint, local_bytes.div_ceil(4).max(1));
        let shared_words = module.constant(uint, shared_bytes.div_ceil(4).max(1));
        let local_array = module.type_array(uint, local_words);
        let shared_array = module.type_array(uint, shared_words);
        let local_ty = module.type_pointer(StorageClass::Private, local_array);
        let shared_ty = module.type_pointer(StorageClass::Workgroup, shared_array);
        let local = module.variable(local_ty, StorageClass::Private);
        let shared = if matches!(guest.stage, Stage::Compute | Stage::Task | Stage::Mesh) {
            module.variable(shared_ty, StorageClass::Workgroup)
        } else {
            0
        };
        let local_pointer = module.type_pointer(StorageClass::Private, uint);
        let shared_pointer = module.type_pointer(StorageClass::Workgroup, uint);
        let (fragment_outputs, fragment_depth, fragment_mask) =
            stages::fragment_declarations(module, guest, spec);
        let (images, samplers) = images::declare(module, spec, uint)?;
        let image_cache = images::Cache::plan(guest, &images, &samplers);
        let mesh = guest
            .mesh
            .as_ref()
            .map(|info| mesh::State::declare(module, info, uint))
            .transpose()?;
        let vertex_stage = vertex_stages::State::declare(module, guest, insts, spec, uint)?;
        let matrix = matrix::State::declare(module, guest, spec, uint);
        let writes_rate = insts
            .iter()
            .any(|inst| matches!(inst, Inst::AttrStore { address: 0x5c, .. }))
            || guest
                .mesh
                .as_ref()
                .is_some_and(|m| m.primitive_lines.contains(&23));
        if writes_rate {
            module.extension("SPV_KHR_fragment_shading_rate");
            module.capability(Capability::FragmentShadingRateKHR);
        }
        let page_table_lookup =
            page_table::should_outline(guest).then(|| page_table::declare(module, uint, uint64));
        Ok(Self {
            push,
            uint64,
            ptr32,
            ptr64,
            metadata: metadata::Readers::declare(module, uint, uint64),
            push64,
            root: 0,
            root_snapshot: root_snapshot::Snapshot::default(),
            cbuf_missing: [None; CBUF_COUNT],
            constant_banks: analysis
                .native_constants
                .iter()
                .fold(0, |mask, use_| mask | (1 << use_.bank)),
            packed_half: spec.preserved_float16,
            packed_half_used: false,
            denorm_flush_32: spec.denorm_flush_32
                && float_controls::module_flush_safe(guest, insts),
            denorm_flush_used: false,
            warp32: spec.subgroup_size == 32,
            uniform_r2ur: uniform_broadcast::copies(guest.stage, insts, &guest.words),
            lo: 0,
            hi: 0,
            cb_result: 0,
            image_policy_result: 0,
            // C0/C2 are driver metadata and C1 is immutable source. C17 is
            // driver data except in Geometry. Compute-layout uniforms use
            // global pointers and retain ordinary global-access faults.
            user_cbuf_end: match (guest.info.driver.kind, guest.stage) {
                (DriverKind::Graphics { .. }, Stage::Geometry) => 18,
                (DriverKind::Graphics { .. }, _) => 17,
                _ => 3,
            },
            constant_loads: [None; 12],
            global_access: analysis.global_access != 0,
            global_writes: analysis.global_access & ACCESS_WRITE != 0,
            readonly_constant_banks: spec.readonly_constant_banks,
            qualified_constant_banks: spec.qualified_constant_banks,
            constant_domain: None,
            matrix_loads: [None; 2],
            page_table_lookup,
            ssbo_hint_slots: analysis.ssbo_hint_slots.clone(),
            ssbo_direct_targets: analysis.ssbo_direct_targets.clone(),
            ssbo_hints: Vec::new(),
            stage: guest.stage.native_index(),
            site: 0,
            instruction: None,
            uint8,
            uint16,
            ptr8,
            ptr16,
            local,
            local_pointer,
            local_bytes,
            shared,
            shared_pointer,
            shared_bytes,
            cas_seen: 0,
            cas_seen64: 0,
            fragment_outputs,
            fragment_depth,
            fragment_mask,
            fragment_alpha: guest.info.fragment_mask & 8 != 0,
            alpha_test: spec.alpha_test,
            images,
            metadata_queries: analysis.metadata_queries.clone(),
            samplers,
            image_cache,
            image_lookup_block: 0,
            image_lookup_cache: Vec::new(),
            mesh,
            matrix,
            matrix_layouts: Vec::new(),
            vertex_stage,
            writes_rate,
            fault_reporting: spec.fault_reporting || spec.fault_capture,
            fault_capture: spec
                .fault_capture
                .then(|| faults::declare_capture(module, uint, uint64)),
            fault_report: None,
            dynamic_texture_offsets: spec.dynamic_texture_offsets,
        })
    }

    pub fn interface(&self) -> Vec<u32> {
        let mut interface: Vec<_> = [self.push, self.local, self.shared]
            .into_iter()
            .filter(|&id| id != 0)
            .collect();
        interface.extend(self.fragment_outputs.iter().map(|o| o.variable));
        interface.extend(self.fragment_depth.map(|(var, _)| var));
        interface.extend(self.fragment_mask.map(|(var, _)| var));
        interface.extend(self.images.iter().map(|i| i.variable));
        interface.extend(self.samplers.iter().map(|i| i.variable));
        if let Some(mesh) = &self.mesh {
            interface.extend(mesh.interface());
        }
        if let Some(stage) = &self.vertex_stage {
            interface.extend(stage.interface());
        }
        if let Some(matrix) = &self.matrix {
            interface.extend(matrix.interface());
        }
        interface
    }

    pub fn function_variables(&mut self, module: &mut Module, uint: u32) {
        let p32 = module.type_pointer(StorageClass::Function, uint);
        let p64 = module.type_pointer(StorageClass::Function, self.uint64);
        self.lo = module.fn_var(p32);
        self.hi = module.fn_var(p32);
        self.cb_result = module.fn_var(p32);
        self.image_policy_result = module.fn_var(p32);
        self.cas_seen = module.fn_var(p32);
        self.cas_seen64 = module.fn_var(p64);
        self.image_cache.function_variables(module, uint);
    }
}

impl Gen {
    #[inline]
    pub(in crate::emit) fn native_fault_reporting(&self) -> bool {
        self.native.as_ref().is_some_and(|n| n.fault_reporting)
    }

    pub(super) fn native_mode(&self, word: crate::instruction::Word) -> Error {
        Error::Mode {
            index: self.native.as_ref().map_or(0, |n| n.site as usize / 16),
            opcode: word.opcode(),
        }
    }

    pub(super) fn native_instruction(
        &mut self,
        word: crate::instruction::Word,
        guard: Guard,
    ) -> Result<(), Error> {
        match word.opcode() {
            0x211 | 0x811 | 0xa11 | 0xc11 | 0x291 | 0x891 => self.native_lea(word),
            0x224 | 0x424 | 0x624 | 0x824 | 0xa24 | 0xc24 | 0xe24 | 0x2a4 | 0x4a4 | 0x8a4
            | 0x225 | 0x227 | 0x625 | 0x825 | 0x827 | 0xa27 | 0x2a5 | 0x8a5 => {
                self.native_imad(word)
            }
            0xfae => self.native_global_to_shared(word),
            0x209 | 0x809 | 0xa09 | 0xc09 => self.native_float_minmax(word),
            0x219 | 0x419 | 0x819 | 0xa19 | 0xc19 | 0x899 | 0x299 | 0x499 => {
                self.native_funnel_shift(word)
            }
            0xb82 | 0xab9 | 0xabb => self.native_constant_load(word),
            0x324 | 0x924 => self.native_geometry_out(word),
            0x210 | 0x810 | 0xa10 | 0xc10 | 0x290 | 0x890 => self.native_iadd3(word),
            0x212 | 0x812 | 0xa12 | 0xc12 | 0x292 | 0x892 => self.native_lop3(word),
            0x81c | 0x89c => self.native_plop3(word),
            0x381 | 0x981 | 0x386 | 0x986 => self.native_global(word),
            0x98e | 0x9a8 | 0x3a8 | 0x3a9 | 0xf8c | 0x38c | 0x38d => self.native_atomic(word),
            0x83b => self.native_matrix_load(word),
            0x923 | 0x927 if self.native.as_ref().unwrap().vertex_stage.is_some() => {
                self.native_vertex_buffer(word)
            }
            0x923 | 0x927 => self.native_stage_buffer(word),
            0xb60 | 0xf60 | 0x361 | 0xb63 | 0xf63 | 0xb69 | 0xf69 | 0x36a | 0xb6c | 0xf6c => {
                self.native_texture(word)
            }
            0xb66 | 0xf66 | 0x367 | 0xb6f | 0x370 | 0xb97 | 0xb9b | 0x593 | 0x59f => {
                self.native_image_operation(word)
            }
            0x387 | 0x983 | 0x987 | 0x388 | 0x984 | 0x988 => self.native_local(word),
            0x992 | 0x9ab | 0xb1d | 0x91a | 0x9af => self.native_barrier(word),
            0x230 | 0x430 | 0x630 => self.native_half_add(word, guard),
            0x234 | 0x434 | 0x634 => self.native_half_setp(word),
            0x231 | 0x431 | 0x631 | 0x831 | 0xa31 => self.native_half_fma(word, guard),
            0x232 | 0x832 | 0xa32 => self.native_half_mul(word, guard),
            0x23c => self.native_hmma(word, guard),
            0x240 | 0x840 => self.native_half_minmax(word, guard),
            0x806 | 0x886 => self.native_vote(word, guard),
            0x589 | 0x989 | 0xf89 => self.native_shfl(word, guard),
            0x3a1 => self.native_match(word),
            0x3c4 => self.native_redux(word),
            0x3c2 => self.native_r2ur(word, guard),
            0x23a => self.transpose(word.bits(16, 8) as u8, word.bits(24, 8) as u8, guard),
            _ => Err(self.native_mode(word)),
        }
    }
    pub(super) fn native_open(&mut self) {
        let Some(native) = &self.native else { return };
        let (
            push,
            pointer,
            ty,
            stage,
            constant_banks,
            user_cbuf_end,
            fault_reporting,
            fault_capture,
        ) = (
            native.push,
            native.push64,
            native.uint64,
            native.stage,
            native.constant_banks,
            native.user_cbuf_end,
            native.fault_reporting,
            native.fault_capture.is_some(),
        );
        let stage = self.uconst(stage as u32);
        let pointer = self
            .module
            .access_chain(pointer, push, &[self.index0, stage]);
        let root = self.module.load(ty, pointer);
        self.native.as_mut().unwrap().root = root;
        self.native_root_snapshot_open(constant_banks);
        self.native_ssbo_hints_open();
        let mut cbuf_missing = [None; CBUF_COUNT];
        if fault_reporting && !fault_capture {
            for bank in 3..user_cbuf_end {
                if constant_banks & (1 << bank) == 0 {
                    continue;
                }
                let bank_id = self.uconst(bank);
                let (_, size) = self.native_cbuf_descriptor(bank_id);
                let missing = spv_binary!(self.module, OpIEqual, self.bool_ty, size, self.zero);
                cbuf_missing[bank as usize] = Some(missing);
            }
        }
        self.native.as_mut().unwrap().cbuf_missing = cbuf_missing;
        self.native_image_cache_open();
        self.native_matrix_open();
    }

    pub(super) fn native_u64(&mut self, value: u64) -> u32 {
        self.module
            .constant64(self.native.as_ref().unwrap().uint64, value)
    }

    pub(super) fn native_widen(&mut self, value: u32) -> u32 {
        spv_result!(self.module, OpUConvert, self.native.as_ref().unwrap().uint64, unsigned_value: IdRef::from(value))
    }

    pub(super) fn native_pair(&mut self, low: u32, high: u32) -> u32 {
        if let (Some(lo), Some(hi)) = (self.uint_literal(low), self.uint_literal(high)) {
            return self.native_u64(u64::from(lo) | (u64::from(hi) << 32));
        }
        let low = self.native_widen(low);
        let high = self.native_widen(high);
        let shift = self.native_u64(32);
        let ty = self.native.as_ref().unwrap().uint64;
        let high = spv_shift!(self.module, OpShiftLeftLogical, ty, high, shift);
        spv_binary!(self.module, OpBitwiseOr, ty, low, high)
    }

    pub(super) fn native_add(&mut self, address: u32, bytes: u32) -> u32 {
        let ty = self.native.as_ref().unwrap().uint64;
        spv_binary!(self.module, OpIAdd, ty, address, bytes)
    }

    pub(super) fn native_read32(&mut self, address: u32) -> u32 {
        let pointer = spv_result!(self.module, OpConvertUToPtr, self.native.as_ref().unwrap().ptr32, integer_value: IdRef::from(address));
        self.native_global_load(self.uint_ty, pointer, 4, None)
    }
}
