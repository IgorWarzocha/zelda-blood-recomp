//! Packed guest words enter and leave cooperative fragments through u32 LDS.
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
        let eight = self.uconst(8);
        let r = self.module.with_id(132, self.uint_ty, &[row, eight]);
        let index = self.module.with_id(128, self.uint_ty, &[r, pair]);
        let subgroup = self.module.load(self.uint_ty, state.subgroup);
        let words = self.uconst(state.tile_words);
        let base = self.module.with_id(132, self.uint_ty, &[subgroup, words]);
        let ai = self.module.with_id(128, self.uint_ty, &[base, index]);
        let mut tiles = Vec::with_capacity(groups);
        for group in 0..groups {
            let bbase = self.native_matrix_index(base, 128 + group as u32 * 256);
            let cbase = self.native_matrix_index(base, 256 + group as u32 * 256);
            let bi = self.module.with_id(128, self.uint_ty, &[bbase, index]);
            let ci = self.module.with_id(128, self.uint_ty, &[cbase, index]);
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
            // Stride is measured in pointee units, so a 16-half row/column
            // occupies eight u32 words. Every matrix base stays 16-byte aligned.
            stride: eight,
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
                self.native_matrix_put(layout.ai, row * 64 + 4, self.zero);
            }
        }
        for tile in layout.padded_groups * 2..groups * 2 {
            let bi = layout.tiles[tile / 2].bi;
            self.native_matrix_put(bi, (tile % 2) as u32 * 64 + 4, self.zero);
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
        for k in 0..depth / 8 {
            let a = words[0].bits(24, 8) as u8;
            for row in 0..2u8 {
                let packed = self.reg(a + k * 2 + row);
                self.native_matrix_put(layout.ai, u32::from(row) * 64, packed);
            }
            for tile in 0..groups * 2 {
                let packed = if let Some(source) = words.get(tile) {
                    let b = source.bits(32, 8) as u8;
                    self.reg(b + k)
                } else {
                    self.zero
                };
                // B's two guest halves are adjacent K rows of one column.
                // Column-major scratch makes one original packed word a store.
                self.native_matrix_put(layout.tiles[tile / 2].bi, (tile % 2) as u32 * 64, packed);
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
                    .with_id(4457, state.types[1], &[bp, self.one, layout.stride]);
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
                        let index = self.native_matrix_index(tile.ci, row * 64 + column as u32 * 4);
                        let pointer = self.native_matrix_pointer(index);
                        let value = self.module.load(self.uint_ty, pointer);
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
