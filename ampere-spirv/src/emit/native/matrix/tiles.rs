//! Packed guest words enter and leave cooperative fragments through u32 LDS.
use super::*;
use super::{operands::Operands, region::Accumulator};
use rspirv2::core::operands::StorageClass;
use rspirv2::operand::IdRef;

struct Tile {
    bbase: Vec<u32>,
    bi: Vec<u32>,
    cbase: u32,
    ci: u32,
}

pub(super) struct Layout {
    state: State,
    abase: Vec<u32>,
    ai: Vec<u32>,
    stride: u32,
    tiles: Vec<Tile>,
}

impl Gen {
    pub(super) fn native_matrix_layout(&mut self, groups: usize, bank: usize) -> Layout {
        let state = self.native.as_ref().unwrap().matrix.unwrap();
        let lane = self.native_lane();
        let two = self.uconst(2);
        let mask = self.uconst(3);
        let row = spv_shift!(self.module, OpShiftRightLogical, self.uint_ty, lane, two);
        let pair = spv_binary!(self.module, OpBitwiseAnd, self.uint_ty, lane, mask);
        let eight = self.uconst(8);
        let r = spv_binary!(self.module, OpIMul, self.uint_ty, row, eight);
        let index = spv_binary!(self.module, OpIAdd, self.uint_ty, r, pair);
        let subgroup = self.module.load(self.uint_ty, state.subgroup);
        let words = self.uconst(state.tile_words * state.banks as u32);
        let base = spv_binary!(self.module, OpIMul, self.uint_ty, subgroup, words);
        let base = if bank == 0 {
            base
        } else {
            self.native_matrix_index(base, state.tile_words * bank as u32)
        };
        let abase: Vec<_> = (0..state.kplanes)
            .map(|plane| self.native_matrix_index(base, plane as u32 * 128))
            .collect();
        let ai = abase
            .iter()
            .map(|&base| spv_binary!(self.module, OpIAdd, self.uint_ty, base, index))
            .collect();
        let mut tiles = Vec::with_capacity(groups);
        for group in 0..groups {
            let b_offset = 128 * (state.kplanes + group * (state.kplanes + 1)) as u32;
            let bbase: Vec<_> = (0..state.kplanes)
                .map(|plane| self.native_matrix_index(base, b_offset + plane as u32 * 128))
                .collect();
            let bi = bbase
                .iter()
                .map(|&base| spv_binary!(self.module, OpIAdd, self.uint_ty, base, index))
                .collect();
            let cbase = self.native_matrix_index(base, b_offset + state.kplanes as u32 * 128);
            let ci = spv_binary!(self.module, OpIAdd, self.uint_ty, cbase, index);
            tiles.push(Tile {
                bbase,
                cbase,
                bi,
                ci,
            });
        }
        Layout {
            state,
            abase,
            ai,
            // Stride is measured in pointee units, so a 16-half row/column
            // occupies eight u32 words. Every matrix base stays 16-byte aligned.
            stride: eight,
            tiles,
        }
    }

    pub(in crate::emit::native) fn native_matrix_open(&mut self) {
        let Some(state) = self.native.as_ref().and_then(|native| native.matrix) else {
            return;
        };
        // Guest code cannot address this separate scratch variable. Only the
        // live K8 halves are overwritten later, so padding stays zero for the
        // entire invocation. The first staging barrier publishes these stores.
        for bank in 0..state.banks {
            let layout = self.native_matrix_layout(state.groups, bank);
            for plane in 0..state.kplanes {
                for row in 0..2 {
                    self.native_matrix_put(layout.ai[plane], row * 64 + 4, self.zero);
                }
                for tile in &layout.tiles {
                    for column in 0..2 {
                        self.native_matrix_put(tile.bi[plane], column * 64 + 4, self.zero);
                    }
                }
            }
        }
    }

    fn native_matrix_stage(
        &mut self,
        groups: usize,
        k: usize,
        plane: usize,
        layout: &Layout,
        operands: &Operands,
    ) {
        if let Some(registers) = operands.a_stage(k) {
            for (row, reg) in registers.into_iter().enumerate() {
                let packed = self.reg(reg);
                self.native_matrix_put(layout.ai[plane], row as u32 * 64, packed);
            }
        }
        for group in 0..groups {
            if let Some(registers) = operands.b_stage(group, k) {
                for (column, reg) in registers.into_iter().enumerate() {
                    // B's packed halves occupy adjacent K rows in column-major scratch.
                    let packed = self.reg(reg);
                    self.native_matrix_put(
                        layout.tiles[group].bi[plane],
                        column as u32 * 64,
                        packed,
                    );
                }
            }
        }
    }

    pub(super) fn native_matrix_batch(
        &mut self,
        words: &[Word],
        initial: &[Option<u32>],
        layout: &Layout,
        operands: &mut Operands,
    ) -> Vec<Accumulator> {
        let state = layout.state;
        let groups = words.len().div_ceil(2);
        let zero = self.fconst(0);
        let zero = spv_result!(self.module, OpFConvert, state.half, float_value: IdRef::from(zero));
        let mut accumulators = initial.to_vec();
        for group in 0..groups {
            let first = group * 2;
            if accumulators[group].is_none()
                && words[first..words.len().min(first + 2)]
                    .iter()
                    .all(|word| word.bits(64, 8) == 255)
            {
                accumulators[group] = Some(self.module.construct(state.types[2], &[zero]));
            }
            if accumulators[group].is_some() {
                continue;
            }
            for tile in first..first + 2 {
                let source = words.get(tile).copied();
                for row in 0..2u8 {
                    let packed = if let Some(source) = source {
                        let c = source.bits(64, 8) as u8;
                        self.reg(if c == 255 { 255 } else { c + row })
                    } else {
                        self.zero
                    };
                    self.native_matrix_put(
                        layout.tiles[group].ci,
                        u32::from(row) * 64 + (tile % 2) as u32 * 4,
                        packed,
                    );
                }
            }
        }
        let steps = usize::from(operands.depth / 8);
        let prestaged = layout.state.kplanes >= steps;
        if prestaged {
            for k in 0..steps {
                self.native_matrix_stage(groups, k, k, layout, operands);
            }
            self.native_matrix_barrier();
        }
        for k in 0..steps {
            let plane = if prestaged { k } else { 0 };
            if !prestaged {
                self.native_matrix_stage(groups, k, plane, layout, operands);
                self.native_matrix_barrier();
            }
            // The publication barrier also retires scratch reads, even when
            // every input here was retained and this batch stages no writes.
            let a = *operands.a(k).get_or_insert_with(|| {
                let ap = self.native_matrix_pointer(layout.abase[plane]);
                self.cooperative_matrix_load(state.types[0], ap, self.zero, layout.stride)
            });
            for (group, accumulator) in accumulators.iter_mut().enumerate() {
                let tile = &layout.tiles[group];
                let b = *operands.b(group, k).get_or_insert_with(|| {
                    let bp = self.native_matrix_pointer(tile.bbase[plane]);
                    self.cooperative_matrix_load(state.types[1], bp, self.one, layout.stride)
                });
                let c = accumulator.unwrap_or_else(|| {
                    let cp = self.native_matrix_pointer(tile.cbase);
                    self.cooperative_matrix_load(state.types[2], cp, self.zero, layout.stride)
                });
                // Separate MMAs preserve both guest K8 F16 rounding boundaries.
                // Disjoint K planes eliminate only the scratch overwrite edge.
                *accumulator = Some(
                    spv_result!(self.module, OpCooperativeMatrixMulAddKHR, state.types[2], a: IdRef::from(a), b: IdRef::from(b), c: IdRef::from(c), cooperative_matrix_operands: None),
                );
            }
            if !prestaged && k + 1 < steps {
                self.native_matrix_barrier();
            }
        }
        accumulators
            .into_iter()
            .enumerate()
            .map(|(group, value)| Accumulator {
                value: value.unwrap(),
                dest: std::array::from_fn(|lane| {
                    words
                        .get(group * 2 + lane)
                        .map_or(255, |word| word.bits(16, 8) as u8)
                }),
            })
            .collect()
    }

    pub(super) fn native_matrix_export(&mut self, values: &[Accumulator], layout: &Layout) {
        for chunk in values.chunks(layout.tiles.len()) {
            for (value, tile) in chunk.iter().zip(&layout.tiles) {
                let pointer = self.native_matrix_pointer(tile.cbase);
                self.cooperative_matrix_store(pointer, value.value, layout.stride);
            }
            self.native_matrix_barrier();
            let mut packed = Vec::new();
            for (value, tile) in chunk.iter().zip(&layout.tiles) {
                for (column, &destination) in value.dest.iter().enumerate() {
                    if destination == 255 {
                        continue;
                    }
                    for row in 0..2u32 {
                        let index = self.native_matrix_index(tile.ci, row * 64 + column as u32 * 4);
                        let pointer = self.native_matrix_pointer(index);
                        let value =
                            self.coherent_load(self.uint_ty, pointer, StorageClass::Workgroup);
                        packed.push((destination + row as u8, value));
                    }
                }
            }
            self.native_matrix_barrier();
            for (destination, value) in packed {
                self.write(Dest::Reg(destination), value, Guard::always());
            }
        }
    }
}
