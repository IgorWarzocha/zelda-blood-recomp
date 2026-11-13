//! Hardware-qualified F16 cooperative HMMA. Shared tiles make host fragment
//! layout irrelevant. Each K=8 step retains the guest half rounding boundary;
//! hardware summation order need not match the software FMA reference bitwise.
use super::*;
use crate::instruction::Word;
mod pair;

pub(super) fn depth(word: Word) -> Option<u8> {
    let dest = word.bits(16, 8);
    let a = word.bits(24, 8);
    let b = word.bits(32, 8);
    let c = word.bits(64, 8);
    let mode = word.word(2) & !0xff;
    let depth = if mode == 0 { 8 } else { 16 };
    let ac = depth / 4;
    let bc = depth / 8;
    (word.opcode() == 0x23c
        && word.predicate() == 7
        && matches!(mode, 0 | 0x800)
        && word.word(1) & !0xff == 0
        && word.word(3) & 0xc000_01ff == 0
        && dest % 2 == 0
        && dest <= 252
        && a % ac == 0
        && a + ac <= 255
        && b % bc == 0
        && b + bc <= 255
        && (c == 255 || (c % 2 == 0 && c <= 252)))
        .then_some(depth as u8)
}

#[derive(Clone, Copy)]
pub(super) struct State {
    scratch: u32,
    subgroup: u32,
    half: u32,
    types: [u32; 3],
    tile_words: u32,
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
        // Specialization carries no host shared-memory limit. Extra quartet
        // scratch must fit Vulkan's guaranteed 32 KiB with guest shared storage;
        // larger workgroups retain the existing pair footprint.
        let quartet_bytes = threads.checked_div(32)?.checked_mul(1280 * 2)?;
        let quartet_fits = guest
            .info
            .shared_bytes
            .div_ceil(4)
            .checked_mul(4)?
            .checked_add(quartet_bytes)?
            <= 32768;
        let tile_words =
            if quartet_fits && guest.words.windows(4).any(|w| pair::quartet(w).is_some()) {
                1280
            } else {
                768
            };
        let words = threads.checked_div(32)?.checked_mul(tile_words)?;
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
            tile_words,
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
        self.native_cooperative_hmma_tiles(&[word], depth)
    }

    fn native_cooperative_hmma_tiles(&mut self, words: &[Word], depth: u8) -> Result<(), Error> {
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
        let tile = self.uconst(state.tile_words);
        let base = self.module.with_id(132, self.uint_ty, &[subgroup, tile]);
        let abase = base;
        let ai = self.module.with_id(128, self.uint_ty, &[abase, aindex]);
        let groups = words.len().div_ceil(2);
        let mut tiles = Vec::new();
        for group in 0..groups {
            let bbase = self.native_matrix_index(base, 256 + group as u32 * 512);
            let cbase = self.native_matrix_index(base, 512 + group as u32 * 512);
            let bi = self.module.with_id(128, self.uint_ty, &[bbase, bindex]);
            let ci = self.module.with_id(128, self.uint_ty, &[cbase, aindex]);
            tiles.push((bbase, cbase, bi, ci));
        }
        let zero = self.fconst(0);
        let zero = self.module.with_id(115, state.half, &[zero]);
        // Every source is captured before any destination is written. Padding is
        // disjoint from live K=8 elements and stays zero across both K steps.
        for row in 0..2u32 {
            for j in 0..2u32 {
                self.native_matrix_put(ai, row * 128 + j + 8, zero);
            }
        }
        for tile in 0..groups * 2 {
            let source = words.get(tile).copied();
            let (_, _, bi, ci) = tiles[tile / 2];
            for j in 0..2u32 {
                self.native_matrix_put(bi, j * 16 + (tile % 2) as u32 * 8 + 128, zero);
            }
            for row in 0..2u8 {
                let values = if let Some(source) = source {
                    let c = source.bits(64, 8) as u8;
                    let packed = self.reg(if c == 255 { 255 } else { c + row });
                    self.native_matrix_half_pair(packed)
                } else {
                    [zero; 2]
                };
                for j in 0..2u32 {
                    self.native_matrix_put(
                        ci,
                        u32::from(row) * 128 + j + (tile % 2) as u32 * 8,
                        values[j as usize],
                    );
                }
            }
        }
        let mut accumulators = vec![None; groups];
        let layout = self.zero;
        let stride = sixteen;
        for k in 0..depth / 8 {
            let a = words[0].bits(24, 8) as u8;
            for row in 0..2u8 {
                let packed = self.reg(a + k * 2 + row);
                let values = self.native_matrix_half_pair(packed);
                for j in 0..2u32 {
                    self.native_matrix_put(ai, u32::from(row) * 128 + j, values[j as usize]);
                }
            }
            for tile in 0..groups * 2 {
                let source = words.get(tile).copied();
                let (_, _, bi, _) = tiles[tile / 2];
                let values = if let Some(source) = source {
                    let b = source.bits(32, 8) as u8;
                    let packed = self.reg(b + k);
                    self.native_matrix_half_pair(packed)
                } else {
                    [zero; 2]
                };
                for j in 0..2u32 {
                    let offset = j * 16 + (tile % 2) as u32 * 8;
                    self.native_matrix_put(bi, offset, values[j as usize]);
                }
            }
            self.native_matrix_barrier();
            let ap = self.native_matrix_pointer(abase);
            let a = self
                .module
                .with_id(4457, state.types[0], &[ap, layout, stride]);
            for (group, &(bbase, cbase, _, _)) in tiles.iter().enumerate() {
                let bp = self.native_matrix_pointer(bbase);
                let cp = self.native_matrix_pointer(cbase);
                let b = self
                    .module
                    .with_id(4457, state.types[1], &[bp, layout, stride]);
                let c = accumulators[group].unwrap_or_else(|| {
                    self.module
                        .with_id(4457, state.types[2], &[cp, layout, stride])
                });
                accumulators[group] = Some(self.module.with_id(4459, state.types[2], &[a, b, c]));
            }
            // Only the next K step overwrites A/B storage read by this step.
            // The final store targets disjoint C storage and consumes MMA SSA.
            if k + 1 < depth / 8 {
                self.native_matrix_barrier();
            }
        }
        for (group, &(_, cbase, _, _)) in tiles.iter().enumerate() {
            let pointer = self.native_matrix_pointer(cbase);
            self.module.code(
                4458,
                &[
                    pointer,
                    accumulators[group].ok_or(Error::Code)?,
                    layout,
                    stride,
                ],
            );
        }
        self.native_matrix_barrier();
        let mut packed = Vec::new();
        for (tile, source) in words.iter().enumerate() {
            let (_, _, _, ci) = tiles[tile / 2];
            let destination = source.bits(16, 8) as u8;
            for row in 0..2u32 {
                let mut values = Vec::new();
                for j in 0..2u32 {
                    let index = self.native_matrix_index(ci, row * 128 + j + (tile % 2) as u32 * 8);
                    let pointer = self.native_matrix_pointer(index);
                    let value = self.module.load(state.half, pointer);
                    values.push(self.module.with_id(115, self.float_ty, &[value]));
                }
                let vector = self.module.with_id(80, self.vec2, &values);
                let value = self.module.ext(self.uint_ty, self.glsl, 58, &[vector]);
                packed.push((destination + row as u8, value));
            }
        }
        self.native_matrix_barrier();
        for (destination, value) in packed {
            self.write(Dest::Reg(destination), value, Guard::always());
        }
        Ok(())
    }
}
