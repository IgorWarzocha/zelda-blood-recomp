//! Packed guest words enter and leave cooperative fragments through u32 LDS.
use super::*;
use super::{operands::Operands, region::Accumulator};
use rspirv2::core::operands::StorageClass;
use rspirv2::operand::IdRef;

pub(super) struct Layout {
    state: State,
    abase: Vec<u32>,
    ai_rows: Vec<[u32; 2]>,
    stride: u32,
    tiles: Vec<MatrixTileIds>,
}

impl Gen {
    fn native_matrix_index_opt(&mut self, base: u32, offset: u32) -> u32 {
        if offset == 0 {
            base
        } else {
            self.native_matrix_index(base, offset)
        }
    }

    fn native_matrix_build_layout(
        &mut self,
        state: State,
        index: u32,
        base0: u32,
        eight: u32,
        groups: usize,
        bank: usize,
    ) -> MatrixLayoutIds {
        let base = self.native_matrix_index_opt(base0, state.tile_words * bank as u32);
        let abase: Vec<_> = (0..state.kplanes)
            .map(|plane| self.native_matrix_index_opt(base, plane as u32 * 128))
            .collect();
        let ai_rows: Vec<[u32; 2]> = abase
            .iter()
            .map(|&base| {
                let ai = spv_binary!(self.module, OpIAdd, self.uint_ty, base, index);
                [ai, self.native_matrix_index(ai, 64)]
            })
            .collect();
        let mut tiles = Vec::with_capacity(groups);
        for group in 0..groups {
            let b_offset = 128 * (state.kplanes + group * (state.kplanes + 1)) as u32;
            let bbase: Vec<_> = (0..state.kplanes)
                .map(|plane| self.native_matrix_index_opt(base, b_offset + plane as u32 * 128))
                .collect();
            let bi_cols: Vec<[u32; 2]> = bbase
                .iter()
                .map(|&base| {
                    let bi = spv_binary!(self.module, OpIAdd, self.uint_ty, base, index);
                    [bi, self.native_matrix_index(bi, 64)]
                })
                .collect();
            let cbase = self.native_matrix_index_opt(base, b_offset + state.kplanes as u32 * 128);
            let ci = spv_binary!(self.module, OpIAdd, self.uint_ty, cbase, index);
            let ci_slots = [
                ci,
                self.native_matrix_index(ci, 4),
                self.native_matrix_index(ci, 64),
                self.native_matrix_index(ci, 68),
            ];
            tiles.push(MatrixTileIds {
                bbase,
                bi_cols,
                cbase,
                ci_slots,
            });
        }
        MatrixLayoutIds {
            abase,
            ai_rows,
            // Stride is measured in pointee units, so a 16-half row/column
            // occupies eight u32 words. Every matrix base stays 16-byte aligned.
            stride: eight,
            tiles,
        }
    }

    pub(super) fn native_matrix_layout(&mut self, groups: usize, bank: usize) -> Layout {
        let native = self.native.as_ref().unwrap();
        let state = native.matrix.unwrap();
        if let Some(cached) = native.matrix_layouts.get(bank)
            && groups <= cached.tiles.len()
        {
            return Layout {
                state,
                abase: cached.abase.clone(),
                ai_rows: cached.ai_rows.clone(),
                stride: cached.stride,
                tiles: cached.tiles[..groups].to_vec(),
            };
        }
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
        let base0 = spv_binary!(self.module, OpIMul, self.uint_ty, subgroup, words);
        let ids = self.native_matrix_build_layout(state, index, base0, eight, groups, bank);
        Layout {
            state,
            abase: ids.abase,
            ai_rows: ids.ai_rows,
            stride: ids.stride,
            tiles: ids.tiles,
        }
    }

    pub(in crate::emit::native) fn native_matrix_open(&mut self) {
        let Some(state) = self.native.as_ref().and_then(|native| native.matrix) else {
            return;
        };
        self.native.as_mut().unwrap().matrix_layouts.clear();
        // Hoist invariant lane/subgroup scratch coordinates once in the entry
        // block so every HMMA batch reuses them with zero repeated OpIAdd/OpIMul.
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
        let base0 = spv_binary!(self.module, OpIMul, self.uint_ty, subgroup, words);
        // Guest code cannot address this separate scratch variable. Only the
        // live K8 halves are overwritten later, so padding stays zero for the
        // entire invocation. The first staging barrier publishes these stores.
        let mut layouts = Vec::with_capacity(state.banks);
        for bank in 0..state.banks {
            let layout =
                self.native_matrix_build_layout(state, index, base0, eight, state.groups, bank);
            for plane in 0..state.kplanes {
                for row in 0..2 {
                    self.native_matrix_put(layout.ai_rows[plane][row], 4, self.zero);
                }
                for tile in &layout.tiles {
                    for column in 0..2 {
                        self.native_matrix_put(tile.bi_cols[plane][column], 4, self.zero);
                    }
                }
            }
            layouts.push(layout);
        }
        self.native.as_mut().unwrap().matrix_layouts = layouts;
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
                let pointer = self.native_matrix_pointer(layout.ai_rows[plane][row]);
                self.coherent_store(pointer, packed, StorageClass::Workgroup);
            }
        }
        for group in 0..groups {
            if let Some(registers) = operands.b_stage(group, k) {
                for (column, reg) in registers.into_iter().enumerate() {
                    // B's packed halves occupy adjacent K rows in column-major scratch.
                    let packed = self.reg(reg);
                    let pointer =
                        self.native_matrix_pointer(layout.tiles[group].bi_cols[plane][column]);
                    self.coherent_store(pointer, packed, StorageClass::Workgroup);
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
                    let slot = usize::from(row) * 2 + (tile % 2);
                    let pointer = self.native_matrix_pointer(layout.tiles[group].ci_slots[slot]);
                    self.coherent_store(pointer, packed, StorageClass::Workgroup);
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
                    for row in 0..2usize {
                        let pointer = self.native_matrix_pointer(tile.ci_slots[row * 2 + column]);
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
