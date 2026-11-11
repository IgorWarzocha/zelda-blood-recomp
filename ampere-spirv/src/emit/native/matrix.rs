//! Hardware-qualified F16 cooperative HMMA. Shared tiles make host fragment
//! layout irrelevant. Each K=8 step retains the guest half rounding boundary;
//! hardware summation order need not match the software FMA reference bitwise.
use super::*;
use crate::instruction::Word;

#[derive(Clone, Copy)]
pub(super) struct State {
    scratch: u32,
    subgroup: u32,
    half: u32,
    types: [u32; 3],
}

impl State {
    pub fn declare(
        module: &mut Module,
        guest: &Guest,
        spec: &Specialization,
        uint: u32,
    ) -> Option<Self> {
        if !spec.cooperative_matrix
            || guest.stage != Stage::Compute
            || spec.subgroup_size != 32
            || guest.local_size[0] % 32 != 0
            || !guest.words.iter().any(|w| w.opcode() == 0x23c)
        {
            return None;
        }
        let threads = guest
            .local_size
            .iter()
            .try_fold(1u32, |a, &b| a.checked_mul(b))?;
        let words = threads.checked_div(32)?.checked_mul(768)?;
        module.extension("SPV_KHR_cooperative_matrix");
        module.capability_raw(6022);
        module.capability_raw(9);
        let half = module.type_half();
        let length = module.constant(uint, words);
        let array = module.type_array(half, length);
        let pointer = module.type_pointer(4, array);
        let scratch = module.variable(pointer, 4);
        let pointer = module.type_pointer(1, uint);
        let subgroup = module.variable(pointer, 1);
        module.decorate(subgroup, 11, &[40]);
        let scope = module.constant(uint, 3);
        let dimension = module.constant(uint, 16);
        let types = std::array::from_fn(|use_| {
            let use_ = module.constant(uint, use_ as u32);
            module.type_cooperative_matrix(half, scope, dimension, dimension, use_)
        });
        Some(Self {
            scratch,
            subgroup,
            half,
            types,
        })
    }
    pub fn interface(&self) -> [u32; 2] {
        [self.scratch, self.subgroup]
    }
}

impl Gen {
    fn native_matrix_pointer(&mut self, index: u32) -> u32 {
        let state = self.native.as_ref().unwrap().matrix.unwrap();
        let pointer = self.module.type_pointer(4, state.half);
        self.module.access_chain(pointer, state.scratch, &[index])
    }
    fn native_matrix_index(&mut self, base: u32, offset: u32) -> u32 {
        let offset = self.uconst(offset);
        self.module.with_id(128, self.uint_ty, &[base, offset])
    }
    fn native_matrix_put(&mut self, base: u32, offset: u32, value: u32) {
        let index = self.native_matrix_index(base, offset);
        let pointer = self.native_matrix_pointer(index);
        self.module.store(pointer, value);
    }
    fn native_matrix_barrier(&mut self) {
        let scope = self.uconst(3);
        let semantics = self.uconst(0x108);
        self.module.code(224, &[scope, scope, semantics]);
    }
    fn native_matrix_half_pair(&mut self, packed: u32) -> [u32; 2] {
        let half = self.native.as_ref().unwrap().matrix.unwrap().half;
        let (a, b) = self.unpack(packed);
        [
            self.module.with_id(115, half, &[a]),
            self.module.with_id(115, half, &[b]),
        ]
    }
    pub(super) fn native_cooperative_hmma(&mut self, word: Word, depth: u8) -> Result<(), Error> {
        let state = self.native.as_ref().unwrap().matrix.unwrap();
        let lane = self.native_lane();
        let two = self.uconst(2);
        let mask = self.uconst(3);
        let row = self.module.with_id(194, self.uint_ty, &[lane, two]);
        let pair = self.module.with_id(199, self.uint_ty, &[lane, mask]);
        let sixteen = self.uconst(16);
        let thirtytwo = self.uconst(32);
        let r = self.module.with_id(132, self.uint_ty, &[row, sixteen]);
        let p = self.module.with_id(132, self.uint_ty, &[pair, two]);
        let aindex = self.module.with_id(128, self.uint_ty, &[r, p]);
        let p = self.module.with_id(132, self.uint_ty, &[pair, thirtytwo]);
        let bindex = self.module.with_id(128, self.uint_ty, &[p, row]);
        let subgroup = self.module.load(self.uint_ty, state.subgroup);
        let tile = self.uconst(768);
        let base = self.module.with_id(132, self.uint_ty, &[subgroup, tile]);
        let abase = base;
        let bbase = self.native_matrix_index(base, 256);
        let cbase = self.native_matrix_index(base, 512);
        let ai = self.module.with_id(128, self.uint_ty, &[abase, aindex]);
        let bi = self.module.with_id(128, self.uint_ty, &[bbase, bindex]);
        let ci = self.module.with_id(128, self.uint_ty, &[cbase, aindex]);
        let zero = self.fconst(0);
        let zero = self.module.with_id(115, state.half, &[zero]);
        // Snapshot both C rows before any destination can alias them.
        let c = word.bits(64, 8) as u8;
        for row in 0..2u8 {
            let packed = self.reg(if c == 255 { 255 } else { c + row });
            let values = self.native_matrix_half_pair(packed);
            for j in 0..2u32 {
                self.native_matrix_put(ci, u32::from(row) * 128 + j, values[j as usize]);
                self.native_matrix_put(ci, u32::from(row) * 128 + j + 8, zero);
            }
        }
        let mut accumulator = None;
        let layout = self.zero;
        let stride = sixteen;
        for k in 0..depth / 8 {
            let a = word.bits(24, 8) as u8;
            let b = word.bits(32, 8) as u8;
            for row in 0..2u8 {
                let packed = self.reg(a + k * 2 + row);
                let values = self.native_matrix_half_pair(packed);
                for j in 0..2u32 {
                    self.native_matrix_put(ai, u32::from(row) * 128 + j, values[j as usize]);
                    self.native_matrix_put(ai, u32::from(row) * 128 + j + 8, zero);
                }
            }
            let packed = self.reg(b + k);
            let values = self.native_matrix_half_pair(packed);
            for j in 0..2u32 {
                self.native_matrix_put(bi, j * 16, values[j as usize]);
                for offset in [8, 128, 136] {
                    self.native_matrix_put(bi, j * 16 + offset, zero);
                }
            }
            self.native_matrix_barrier();
            let ap = self.native_matrix_pointer(abase);
            let bp = self.native_matrix_pointer(bbase);
            let cp = self.native_matrix_pointer(cbase);
            let a = self
                .module
                .with_id(4457, state.types[0], &[ap, layout, stride]);
            let b = self
                .module
                .with_id(4457, state.types[1], &[bp, layout, stride]);
            let c = accumulator.unwrap_or_else(|| {
                self.module
                    .with_id(4457, state.types[2], &[cp, layout, stride])
            });
            accumulator = Some(self.module.with_id(4459, state.types[2], &[a, b, c]));
            self.native_matrix_barrier();
        }
        let pointer = self.native_matrix_pointer(cbase);
        self.module.code(
            4458,
            &[pointer, accumulator.ok_or(Error::Code)?, layout, stride],
        );
        self.native_matrix_barrier();
        let mut packed = Vec::new();
        for row in 0..2u32 {
            let mut values = Vec::new();
            for j in 0..2u32 {
                let index = self.native_matrix_index(ci, row * 128 + j);
                let pointer = self.native_matrix_pointer(index);
                let value = self.module.load(state.half, pointer);
                values.push(self.module.with_id(115, self.float_ty, &[value]));
            }
            let vector = self.module.with_id(80, self.vec2, &values);
            packed.push(self.module.ext(self.uint_ty, self.glsl, 58, &[vector]));
        }
        self.native_matrix_barrier();
        let destination = word.bits(16, 8) as u8;
        for (row, value) in packed.into_iter().enumerate() {
            self.write(Dest::Reg(destination + row as u8), value, Guard::always());
        }
        Ok(())
    }
}
