//! Cooperative fragments enter and leave the guest register layout through LDS.
use super::region::Accumulator;
use super::*;

#[derive(Clone, Copy)]
struct Tile {
    bbase: u32,
    cbase: u32,
    bi: u32,
    ci: u32,
}

pub(super) struct Layout {
    state: State,
    abase: u32,
    ai: u32,
    stride: u32,
    tiles: Vec<Tile>,
    padded_groups: usize,
}

impl Gen {
    pub(super) fn native_matrix_layout(&mut self, groups: usize) -> Layout {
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
        let words = self.uconst(state.tile_words);
        let base = self.module.with_id(132, self.uint_ty, &[subgroup, words]);
        let ai = self.module.with_id(128, self.uint_ty, &[base, aindex]);
        let mut tiles = Vec::with_capacity(groups);
        for group in 0..groups {
            let bbase = self.native_matrix_index(base, 256 + group as u32 * 512);
            let cbase = self.native_matrix_index(base, 512 + group as u32 * 512);
            let bi = self.module.with_id(128, self.uint_ty, &[bbase, bindex]);
            let ci = self.module.with_id(128, self.uint_ty, &[cbase, aindex]);
            tiles.push(Tile {
                bbase,
                cbase,
                bi,
                ci,
            });
        }
        Layout {
            state,
            abase: base,
            ai,
            stride: sixteen,
            tiles,
            padded_groups: 0,
        }
    }

    pub(super) fn native_matrix_batch(
        &mut self,
        words: &[Word],
        depth: u8,
        initial: &[Option<u32>],
        layout: &mut Layout,
    ) -> Vec<Accumulator> {
        let state = layout.state;
        let groups = words.len().div_ceil(2);
        let zero = self.fconst(0);
        let zero = self.module.with_id(115, state.half, &[zero]);
        if layout.padded_groups == 0 {
            for row in 0..2u32 {
                for j in 0..2u32 {
                    self.native_matrix_put(layout.ai, row * 128 + j + 8, zero);
                }
            }
        }
        for tile in layout.padded_groups * 2..groups * 2 {
            let bi = layout.tiles[tile / 2].bi;
            for j in 0..2u32 {
                self.native_matrix_put(bi, j * 16 + (tile % 2) as u32 * 8 + 128, zero);
            }
        }
        layout.padded_groups = layout.padded_groups.max(groups);
        let mut accumulators = initial.to_vec();
        for group in 0..groups {
            let first = group * 2;
            if accumulators[group].is_none()
                && words[first..words.len().min(first + 2)]
                    .iter()
                    .all(|word| word.bits(64, 8) == 255)
            {
                accumulators[group] = Some(self.module.with_id(80, state.types[2], &[zero]));
            }
            if accumulators[group].is_some() {
                continue;
            }
            for tile in first..first + 2 {
                let source = words.get(tile).copied();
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
                            layout.tiles[group].ci,
                            u32::from(row) * 128 + j + (tile % 2) as u32 * 8,
                            values[j as usize],
                        );
                    }
                }
            }
        }
        for k in 0..depth / 8 {
            let a = words[0].bits(24, 8) as u8;
            for row in 0..2u8 {
                let packed = self.reg(a + k * 2 + row);
                let values = self.native_matrix_half_pair(packed);
                for j in 0..2u32 {
                    self.native_matrix_put(layout.ai, u32::from(row) * 128 + j, values[j as usize]);
                }
            }
            for tile in 0..groups * 2 {
                let values = if let Some(source) = words.get(tile) {
                    let b = source.bits(32, 8) as u8;
                    let packed = self.reg(b + k);
                    self.native_matrix_half_pair(packed)
                } else {
                    [zero; 2]
                };
                for j in 0..2u32 {
                    self.native_matrix_put(
                        layout.tiles[tile / 2].bi,
                        j * 16 + (tile % 2) as u32 * 8,
                        values[j as usize],
                    );
                }
            }
            self.native_matrix_barrier();
            let ap = self.native_matrix_pointer(layout.abase);
            let a = self
                .module
                .with_id(4457, state.types[0], &[ap, self.zero, layout.stride]);
            for (group, accumulator) in accumulators.iter_mut().enumerate() {
                let tile = layout.tiles[group];
                let bp = self.native_matrix_pointer(tile.bbase);
                let b = self
                    .module
                    .with_id(4457, state.types[1], &[bp, self.zero, layout.stride]);
                let c = accumulator.unwrap_or_else(|| {
                    let cp = self.native_matrix_pointer(tile.cbase);
                    self.module
                        .with_id(4457, state.types[2], &[cp, self.zero, layout.stride])
                });
                // Keep every guest K8 F16 accumulation boundary, including the
                // two boundaries of a guest K16 instruction.
                *accumulator = Some(self.module.with_id(4459, state.types[2], &[a, b, c]));
            }
            if k + 1 < depth / 8 {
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
                self.module
                    .code(4458, &[pointer, value.value, self.zero, layout.stride]);
            }
            self.native_matrix_barrier();
            let mut packed = Vec::new();
            for (value, tile) in chunk.iter().zip(&layout.tiles) {
                for (column, &destination) in value.dest.iter().enumerate() {
                    if destination == 255 {
                        continue;
                    }
                    for row in 0..2u32 {
                        let mut values = Vec::new();
                        for j in 0..2u32 {
                            let index = self
                                .native_matrix_index(tile.ci, row * 128 + j + column as u32 * 8);
                            let pointer = self.native_matrix_pointer(index);
                            let value = self.module.load(layout.state.half, pointer);
                            values.push(self.module.with_id(115, self.float_ty, &[value]));
                        }
                        let vector = self.module.with_id(80, self.vec2, &values);
                        let value = self.module.ext(self.uint_ty, self.glsl, 58, &[vector]);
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
