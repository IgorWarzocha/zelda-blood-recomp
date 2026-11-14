//! Exact finite byte-residue lattice, without per-register heap ownership.
use super::{Bank, Congruence, UNKNOWN};

// The existing join partitions all congruences into residues modulo eight
// plus one unresolved class. Nine is that quotient's cardinality, not a cap.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) struct Indices {
    values: [Congruence; 9],
    len: u8,
}

impl Default for Indices {
    fn default() -> Self {
        Self::one(UNKNOWN)
    }
}

fn bucket(value: &Congruence) -> u32 {
    if value.stride < 8 { 8 } else { value.byte % 8 }
}

impl Indices {
    fn empty() -> Self {
        Self {
            values: [UNKNOWN; 9],
            len: 0,
        }
    }

    pub(super) fn one(value: Congruence) -> Self {
        let mut result = Self::empty();
        result.values[0] = value;
        result.len = 1;
        result
    }

    pub(super) fn iter(&self) -> std::slice::Iter<'_, Congruence> {
        self.values[..usize::from(self.len)].iter()
    }

    pub(super) fn shifted(&self, shift: u32, add: u32) -> Self {
        let mut result = Self::empty();
        for value in self.iter() {
            let stride = value
                .stride
                .checked_shl(shift)
                .filter(|&s| s != 0)
                .unwrap_or(1 << 31);
            result.merge(&Self::one(Congruence {
                stride,
                byte: value.byte.wrapping_shl(shift).wrapping_add(add) % stride,
            }));
        }
        result
    }

    pub(super) fn merge(&mut self, other: &Self) -> bool {
        let mut changed = false;
        for &b in other.iter() {
            let len = usize::from(self.len);
            let Some(a) = self.values[..len]
                .iter_mut()
                .find(|a| bucket(a) == bucket(&b))
            else {
                self.values[len] = b;
                self.len += 1;
                changed = true;
                continue;
            };
            let stride = a.stride.min(b.stride).min(
                1u32.checked_shl(a.byte.wrapping_sub(b.byte).trailing_zeros())
                    .unwrap_or(1 << 31),
            );
            let merged = Congruence {
                stride,
                byte: a.byte % stride,
            };
            changed |= *a != merged;
            *a = merged;
        }
        self.values[..usize::from(self.len)].sort_unstable_by_key(bucket);
        changed
    }
}

impl Bank<Indices> {
    pub(super) fn set_index(&mut self, index: usize, value: Indices) {
        if self[index] != value {
            self[index] = value;
        }
    }
}
