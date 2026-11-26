//! Original bound slots, compacted by slot index. The ABI is read at consumption.
use std::sync::Arc;

#[derive(Clone, Default)]
pub struct Run {
    mask: u128,
    values: Values,
}

#[derive(Clone, Default)]
enum Values {
    #[default]
    Empty,
    Roots(Arc<[u32]>),
    Handles(Arc<[u64]>),
    Buffers(Arc<[(u64, u32)]>),
}

impl Run {
    pub fn roots<E>(mask: u128, get: impl FnMut(usize) -> Result<u32, E>) -> Result<Self, E> {
        Self::capture(mask, get, Values::Roots)
    }

    pub fn handles<E>(mask: u128, get: impl FnMut(usize) -> Result<u64, E>) -> Result<Self, E> {
        Self::capture(mask, get, Values::Handles)
    }

    pub fn buffers<E>(
        mask: u128,
        get: impl FnMut(usize) -> Result<(u64, u32), E>,
    ) -> Result<Self, E> {
        Self::capture(mask, get, Values::Buffers)
    }

    fn capture<T: PartialEq + Default, E>(
        mut active: u128,
        mut get: impl FnMut(usize) -> Result<T, E>,
        wrap: impl FnOnce(Arc<[T]>) -> Values,
    ) -> Result<Self, E> {
        let mut values = Vec::new();
        let mut mask = 0;
        while active != 0 {
            let slot = active.trailing_zeros() as usize;
            let value = get(slot)?;
            active &= active - 1;
            if value != T::default() {
                mask |= 1 << slot;
                values.push(value);
            }
        }
        Ok(Self {
            mask,
            values: if mask == 0 {
                Values::Empty
            } else {
                wrap(values.into())
            },
        })
    }

    pub(super) fn same(&self, other: &Self) -> bool {
        self.mask == other.mask
            && match (&self.values, &other.values) {
                (Values::Empty, Values::Empty) => true,
                (Values::Roots(a), Values::Roots(b)) => a == b,
                (Values::Handles(a), Values::Handles(b)) => a == b,
                (Values::Buffers(a), Values::Buffers(b)) => a == b,
                _ => false,
            }
    }

    pub(super) fn same_owner(&self, other: &Self) -> bool {
        self.mask == other.mask
            && match (&self.values, &other.values) {
                (Values::Empty, Values::Empty) => true,
                (Values::Roots(a), Values::Roots(b)) => Arc::ptr_eq(a, b),
                (Values::Handles(a), Values::Handles(b)) => Arc::ptr_eq(a, b),
                (Values::Buffers(a), Values::Buffers(b)) => Arc::ptr_eq(a, b),
                _ => false,
            }
    }

    pub(super) fn ranges(&self) -> &[(u64, u32)] {
        match &self.values {
            Values::Empty => &[],
            Values::Buffers(ranges) => ranges,
            _ => unreachable!("buffer binding run"),
        }
    }

    pub(super) fn next_slot(&self, slot: usize) -> Option<usize> {
        let mask = self.mask.checked_shr(slot as u32)?;
        (mask != 0).then(|| slot + mask.trailing_zeros() as usize)
    }

    pub(super) fn word(&self, slot: usize, lane: usize) -> u32 {
        let Some(bit) = 1u128.checked_shl(slot as u32) else {
            return 0;
        };
        if self.mask & bit == 0 {
            return 0;
        }
        let index = (self.mask & (bit - 1)).count_ones() as usize;
        match &self.values {
            Values::Roots(v) if lane == 0 => v[index],
            Values::Handles(v) if lane < 2 => (v[index] >> (lane * 32)) as u32,
            Values::Buffers(v) => match lane {
                0 => v[index].0 as u32,
                1 => (v[index].0 >> 32) as u32,
                2 => v[index].1,
                _ => 0,
            },
            _ => 0,
        }
    }
}
