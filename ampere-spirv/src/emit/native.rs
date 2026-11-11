//! Resident native-address ABI. No guest address is used as a host pointer.
use super::*;
mod addressing;
mod arithmetic;
mod sampling;
use crate::interface::*;
mod atomic;
mod copy;
mod fault_capture;
mod images;
mod matrix;
mod memory;
mod mesh;
mod stages;
mod vertex_stages;
mod warp;

#[derive(Clone, Copy)]
pub(super) struct FragmentOutput {
    pub variable: u32,
    pub register: u8,
    pub scalar: Scalar,
}

pub(super) struct State {
    pub push: u32,
    pub uint64: u32,
    pub ptr32: u32,
    pub ptr64: u32,
    pub push64: u32,
    pub root: u32,
    pub lo: u32,
    pub hi: u32,
    pub resolved: u32,
    pub cb_result: u32,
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
    pub palette: Vec<u32>,
    mesh: Option<mesh::State>,
    matrix: Option<matrix::State>,
    pub(super) vertex_stage: Option<vertex_stages::State>,
    images: Vec<images::Declaration>,
    samplers: Vec<images::Sampler>,
    fault_capture: bool,
}

impl State {
    pub fn declare(
        module: &mut Module,
        guest: &Guest,
        insts: &[Inst],
        spec: &Specialization,
        uint: u32,
    ) -> Result<Self, Error> {
        if spec.fault_capture && guest.stage != Stage::Compute {
            return Err(Error::Mode {
                index: 0,
                opcode: 0,
            });
        }
        let uint64 = module.type_int(64, 0);
        module.capability_raw(39); // Int8
        module.capability_raw(22); // Int16
        module.capability_raw(4448); // StorageBuffer8BitAccess
        module.extension("SPV_KHR_8bit_storage");
        module.capability_raw(4433); // StorageBuffer16BitAccess
        let uint8 = module.type_int(8, 0);
        let uint16 = module.type_int(16, 0);
        let ptr8 = module.type_pointer(5349, uint8);
        let ptr16 = module.type_pointer(5349, uint16);
        let ptr32 = module.type_pointer(5349, uint);
        let ptr64 = module.type_pointer(5349, uint64);
        let eight = module.constant(uint, STAGE_COUNT as u32);
        let array = module.type_array(uint64, eight);
        module.decorate(array, 6, &[8]);
        let structure = module.type_struct(&[array]);
        module.decorate(structure, 2, &[]);
        module.member_decorate(structure, 0, 35, 0);
        let push_ty = module.type_pointer(9, structure);
        let push64 = module.type_pointer(9, uint64);
        let push = module.variable(push_ty, 9);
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
        let local_ty = module.type_pointer(6, local_array);
        let shared_ty = module.type_pointer(4, shared_array);
        let local = module.variable(local_ty, 6);
        let shared = if matches!(guest.stage, Stage::Compute | Stage::Task | Stage::Mesh) {
            module.variable(shared_ty, 4)
        } else {
            0
        };
        let local_pointer = module.type_pointer(6, uint);
        let shared_pointer = module.type_pointer(4, uint);
        let (fragment_outputs, fragment_depth, fragment_mask) =
            stages::fragment_declarations(module, guest, spec);
        let (images, samplers) = images::declare(module, spec, uint);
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
        let palette = if writes_rate {
            module.extension("SPV_KHR_fragment_shading_rate");
            module.capability_raw(4422);
            (0..16)
                .map(|i| module.spec_constant(uint, 0, 0x56520000 + i))
                .collect()
        } else {
            Vec::new()
        };
        Ok(Self {
            push,
            uint64,
            ptr32,
            ptr64,
            push64,
            root: 0,
            lo: 0,
            hi: 0,
            resolved: 0,
            cb_result: 0,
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
            images,
            samplers,
            mesh,
            matrix,
            vertex_stage,
            palette,
            fault_capture: spec.fault_capture,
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
        let p32 = module.type_pointer(7, uint);
        let p64 = module.type_pointer(7, self.uint64);
        self.lo = module.fn_var(p32);
        self.hi = module.fn_var(p32);
        self.resolved = module.fn_var(p64);
        self.cb_result = module.fn_var(p32);
        self.cas_seen = module.fn_var(p32);
        self.cas_seen64 = module.fn_var(p64);
    }
}

impl Gen {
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
            0x219 | 0x819 | 0xa19 | 0xc19 | 0x899 | 0x299 | 0x499 => self.native_funnel_shift(word),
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
        let (push, pointer, ty, stage) = (native.push, native.push64, native.uint64, native.stage);
        let stage = self.uconst(stage as u32);
        let pointer = self
            .module
            .access_chain(pointer, push, &[self.index0, stage]);
        let root = self.module.load(ty, pointer);
        self.native.as_mut().unwrap().root = root;
    }

    pub(super) fn native_u64(&mut self, value: u64) -> u32 {
        self.module
            .constant64(self.native.as_ref().unwrap().uint64, value)
    }

    pub(super) fn native_widen(&mut self, value: u32) -> u32 {
        self.module
            .with_id(113, self.native.as_ref().unwrap().uint64, &[value])
    }

    pub(super) fn native_pair(&mut self, low: u32, high: u32) -> u32 {
        let low = self.native_widen(low);
        let high = self.native_widen(high);
        let shift = self.native_u64(32);
        let ty = self.native.as_ref().unwrap().uint64;
        let high = self.module.with_id(196, ty, &[high, shift]);
        self.module.with_id(197, ty, &[low, high])
    }

    pub(super) fn native_add(&mut self, address: u32, bytes: u32) -> u32 {
        let ty = self.native.as_ref().unwrap().uint64;
        self.module.with_id(128, ty, &[address, bytes])
    }

    pub(super) fn native_read32(&mut self, address: u32) -> u32 {
        let pointer = self
            .module
            .with_id(120, self.native.as_ref().unwrap().ptr32, &[address]);
        self.module.load_aligned(self.uint_ty, pointer, 4)
    }

    pub(super) fn native_read64(&mut self, address: u32) -> u32 {
        let n = self.native.as_ref().unwrap();
        let pointer = self.module.with_id(120, n.ptr64, &[address]);
        self.module.load_aligned(n.uint64, pointer, 8)
    }

    pub(super) fn native_root32(&mut self, word: u32) -> u32 {
        let offset = self.native_u64(u64::from(word) * 4);
        let address = self.native_add(self.native.as_ref().unwrap().root, offset);
        self.native_read32(address)
    }

    pub(super) fn native_root64(&mut self, word: u32) -> u32 {
        let offset = self.native_u64(u64::from(word) * 4);
        let address = self.native_add(self.native.as_ref().unwrap().root, offset);
        self.native_read64(address)
    }

    pub(super) fn native_cbuf(&mut self, bank: u32, byte: u32, site: u32) -> u32 {
        self.native_cbuf_typed(bank, byte, site, 4)
    }

    pub(super) fn native_cbuf_typed(&mut self, bank: u32, byte: u32, site: u32, bytes: u32) -> u32 {
        let result = self.native.as_ref().unwrap().cb_result;
        self.store(result, self.zero);
        let count = self.uconst(CBUF_COUNT as u32);
        let valid_bank = self.module.with_id(176, self.bool_ty, &[bank, count]);
        let valid_label = self.module.id();
        let bad_label = self.module.id();
        let done = self.module.id();
        self.module.selection_merge(done);
        self.module.branch_cond(valid_bank, valid_label, bad_label);
        self.module.label_id(bad_label);
        let unbound_bank = self.uconst(24);
        let unbound = self
            .module
            .with_id(170, self.bool_ty, &[bank, unbound_bank]);
        let failed = self.module.id();
        let checked = self.module.id();
        self.module.selection_merge(checked);
        self.module.branch_cond(unbound, checked, failed);
        self.module.label_id(failed);
        let address = self.native_pair(byte, bank);
        self.native_fault(address, bytes, ACCESS_READ | ACCESS_CONSTANT, site);
        self.module.branch(checked);
        self.module.label_id(checked);
        self.module.branch(done);
        self.module.label_id(valid_label);
        let stride = self.uconst(16);
        let offset = self.module.with_id(132, self.uint_ty, &[bank, stride]);
        let header = self.uconst(ROOT_CBUF_WORD * 4);
        let offset = self.module.with_id(128, self.uint_ty, &[offset, header]);
        let offset = self.native_widen(offset);
        let entry = self.native_add(self.native.as_ref().unwrap().root, offset);
        let physical = self.native_read64(entry);
        let eight = self.native_u64(8);
        let size_at = self.native_add(entry, eight);
        let size = self.native_read32(size_at);
        let width = self.uconst(bytes);
        let size_ok = self.module.with_id(174, self.bool_ty, &[size, width]);
        let limit = self.module.with_id(130, self.uint_ty, &[size, width]);
        let offset_ok = self.module.with_id(178, self.bool_ty, &[byte, limit]);
        let valid = self
            .module
            .with_id(167, self.bool_ty, &[size_ok, offset_ok]);
        let zero64 = self.native_u64(0);
        let address_ok = self.module.with_id(171, self.bool_ty, &[physical, zero64]);
        let valid = self.module.with_id(167, self.bool_ty, &[valid, address_ok]);
        let mask = self.uconst(bytes - 1);
        let alignment = self.module.with_id(199, self.uint_ty, &[byte, mask]);
        let aligned = self
            .module
            .with_id(170, self.bool_ty, &[alignment, self.zero]);
        let valid = self.module.with_id(167, self.bool_ty, &[valid, aligned]);
        let load = self.module.id();
        let fault = self.module.id();
        let merged = self.module.id();
        self.module.selection_merge(merged);
        self.module.branch_cond(valid, load, fault);
        self.module.label_id(load);
        let offset = self.native_widen(byte);
        let at = self.native_add(physical, offset);
        let n = self.native.as_ref().unwrap();
        let (ty, pointer) = match bytes {
            1 => (n.uint8, n.ptr8),
            2 => (n.uint16, n.ptr16),
            _ => (self.uint_ty, n.ptr32),
        };
        let pointer = self.module.with_id(120, pointer, &[at]);
        let word = self.module.load_aligned(ty, pointer, bytes);
        let word = if bytes < 4 {
            self.module.with_id(113, self.uint_ty, &[word])
        } else {
            word
        };
        self.store(result, word);
        self.module.branch(merged);
        self.module.label_id(fault);
        let address = self.native_pair(byte, bank);
        self.native_fault(address, bytes, ACCESS_READ | ACCESS_CONSTANT, site);
        self.module.branch(merged);
        self.module.label_id(merged);
        self.module.branch(done);
        self.module.label_id(done);
        self.module.load(self.uint_ty, result)
    }

    /// Keep a physical failure attached to this command's completion verdict.
    /// First-address fields are written only by the invocation winning count0.
    pub(super) fn native_fault(&mut self, guest: u32, bytes: u32, access: u32, site: u32) {
        let address = self.native_root64(ROOT_FAULT_WORD);
        let four = self.native_u64(4);
        let count_address = self.native_add(address, four);
        let pointer =
            self.module
                .with_id(120, self.native.as_ref().unwrap().ptr32, &[count_address]);
        let scope = self.uconst(1); // Device
        let semantics = self.uconst(0); // The completion dependency orders the payload.
        let old = self
            .module
            .with_id(234, self.uint_ty, &[pointer, scope, semantics, self.one]);
        let first = self.module.with_id(170, self.bool_ty, &[old, self.zero]);
        let write = self.module.id();
        let merge = self.module.id();
        self.module.selection_merge(merge);
        self.module.branch_cond(first, write, merge);
        self.module.label_id(write);
        let ty = self.native.as_ref().unwrap().uint64;
        let shift = self.native_u64(32);
        let high = self.module.with_id(194, ty, &[guest, shift]);
        let low = self.module.with_id(113, self.uint_ty, &[guest]);
        let high = self.module.with_id(113, self.uint_ty, &[high]);
        let site = self.uconst(site);
        let access = self.uconst(access);
        let bytes = self.uconst(bytes);
        for (word, value) in [(2, low), (3, high), (4, site), (5, access), (6, bytes)] {
            let offset = self.native_u64(word * 4);
            let at = self.native_add(address, offset);
            let pointer = self
                .module
                .with_id(120, self.native.as_ref().unwrap().ptr32, &[at]);
            self.module.store_aligned(pointer, value, 4);
        }
        self.native_capture_fault(address);
        self.module.branch(merge);
        self.module.label_id(merge);
    }

    /// Search only runtime-admitted initialized intervals. A miss is observable
    /// and no physical access is made through the returned zero sentinel.
    pub(super) fn native_resolve(&mut self, guest: u32, bytes: u32, access: u32, site: u32) -> u32 {
        self.native_find_span(guest, bytes, access, site, true)
    }

    pub(super) fn native_find_span(
        &mut self,
        guest: u32,
        bytes: u32,
        access: u32,
        site: u32,
        fault: bool,
    ) -> u32 {
        let n = self.native.as_ref().unwrap();
        let (lo_var, hi_var, result_var, ty) = (n.lo, n.hi, n.resolved, n.uint64);
        let count = self.native_root32(1);
        let directory = self.native_root64(ROOT_MEMORY_WORD);
        let zero64 = self.native_u64(0);
        self.store(lo_var, self.zero);
        self.store(hi_var, count);
        self.store(result_var, zero64);
        let head = self.module.id();
        let body = self.module.id();
        let next = self.module.id();
        let done = self.module.id();
        self.module.branch(head);
        self.module.label_id(head);
        let lo = self.load(self.fn_uint, lo_var);
        let hi = self.load(self.fn_uint, hi_var);
        let more = self.module.with_id(176, self.bool_ty, &[lo, hi]);
        self.module.loop_merge(done, next);
        self.module.branch_cond(more, body, done);
        self.module.label_id(body);
        let sum = self.module.with_id(128, self.uint_ty, &[lo, hi]);
        let mid = self.module.with_id(194, self.uint_ty, &[sum, self.one]);
        let stride = self.uconst((MEMORY_SPAN_WORDS * 4) as u32);
        let offset = self.module.with_id(132, self.uint_ty, &[mid, stride]);
        let offset = self.native_widen(offset);
        let span = self.native_add(directory, offset);
        let base = self.native_read64(span);
        let before = self.module.with_id(176, self.bool_ty, &[guest, base]);
        let lower = self.module.id();
        let upper = self.module.id();
        let searched = self.module.id();
        self.module.selection_merge(searched);
        self.module.branch_cond(before, lower, upper);
        self.module.label_id(lower);
        self.store(hi_var, mid);
        self.module.branch(searched);
        self.module.label_id(upper);
        let sixteen = self.native_u64(16);
        let size_address = self.native_add(span, sixteen);
        let size = self.native_read64(size_address);
        let delta = self.module.with_id(130, ty, &[guest, base]);
        let inside = self.module.with_id(176, self.bool_ty, &[delta, size]);
        let found = self.module.id();
        let beyond = self.module.id();
        let checked = self.module.id();
        self.module.selection_merge(checked);
        self.module.branch_cond(inside, found, beyond);
        self.module.label_id(beyond);
        let after_mid = self.module.with_id(128, self.uint_ty, &[mid, self.one]);
        self.store(lo_var, after_mid);
        self.module.branch(checked);
        self.module.label_id(found);
        let need = self.native_u64(u64::from(bytes));
        let remaining = self.module.with_id(130, ty, &[size, delta]);
        let enough = self.module.with_id(178, self.bool_ty, &[need, remaining]);
        let permission_offset = self.native_u64(24);
        let permission_address = self.native_add(span, permission_offset);
        let permission = self.native_read32(permission_address);
        let requested = self.uconst(access);
        let permission = self
            .module
            .with_id(199, self.uint_ty, &[permission, requested]);
        let permitted = self
            .module
            .with_id(170, self.bool_ty, &[permission, requested]);
        let valid = self.module.with_id(167, self.bool_ty, &[enough, permitted]);
        let eight = self.native_u64(8);
        let physical_address = self.native_add(span, eight);
        let physical = self.native_read64(physical_address);
        let physical = self.native_add(physical, delta);
        let physical = self.module.with_id(169, ty, &[valid, physical, zero64]);
        self.store(result_var, physical);
        self.store(hi_var, lo); // Terminate even when this admitted interval lacks permission.
        self.module.branch(checked);
        self.module.label_id(checked);
        self.module.branch(searched);
        self.module.label_id(searched);
        self.module.branch(next);
        self.module.label_id(next);
        self.module.branch(head);
        self.module.label_id(done);
        let physical = self.module.load(ty, result_var);
        if !fault {
            return physical;
        }
        let missing = self.module.with_id(170, self.bool_ty, &[physical, zero64]);
        let failed = self.module.id();
        let merge = self.module.id();
        self.module.selection_merge(merge);
        self.module.branch_cond(missing, failed, merge);
        self.module.label_id(failed);
        self.native_fault(guest, bytes, access, site);
        self.module.branch(merge);
        self.module.label_id(merge);
        physical
    }
}
