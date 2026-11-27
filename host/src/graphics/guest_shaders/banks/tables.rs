//! Select recorded and inherited COW tables. Only deferred handles acquire
//! submission-local scalar storage, at their original ordered observation.
use super::*;
use std::sync::Arc;

pub(in crate::graphics) use n::PrivateTable as BindingTable;

pub(in crate::graphics) fn mask(table: BindingTable, words: &[u64; 14]) -> u128 {
    match table {
        BindingTable::Uniform => u128::from(words[0] >> 1),
        BindingTable::Storage => u128::from(words[0] >> 19),
        BindingTable::Image => u128::from(words[1]),
        BindingTable::Texture => u128::from(words[2]) | u128::from(words[3]) << 64,
        BindingTable::Sampler => u128::from(words[4]) | u128::from(words[5]) << 64,
        BindingTable::Root(bank) => u128::from(words[6 + bank]),
    }
}

enum Values {
    Uniform(Table<Range, 18>),
    Storage(Table<Range, 16>),
    Texture(Table<u64, 128>),
    Sampler(Table<u64, 128>),
    Image(Table<u64, 32>),
    Root(Table<u32, 64>),
}

impl Values {
    fn retain(table: BindingTable, b: &Bindings) -> Self {
        match table {
            BindingTable::Uniform => Self::Uniform(b.ubo.clone()),
            BindingTable::Storage => Self::Storage(b.ssbo.clone()),
            BindingTable::Texture => Self::Texture(b.textures.clone()),
            BindingTable::Sampler => Self::Sampler(b.samplers.clone()),
            BindingTable::Image => Self::Image(b.images.clone()),
            BindingTable::Root(i) => Self::Root(b.roots[i].clone()),
        }
    }

    fn same(&self, table: BindingTable, b: &Bindings) -> bool {
        match (self, table) {
            (Self::Uniform(a), BindingTable::Uniform) => Arc::ptr_eq(&a.0, &b.ubo.0),
            (Self::Storage(a), BindingTable::Storage) => Arc::ptr_eq(&a.0, &b.ssbo.0),
            (Self::Texture(a), BindingTable::Texture) => Arc::ptr_eq(&a.0, &b.textures.0),
            (Self::Sampler(a), BindingTable::Sampler) => Arc::ptr_eq(&a.0, &b.samplers.0),
            (Self::Image(a), BindingTable::Image) => Arc::ptr_eq(&a.0, &b.images.0),
            (Self::Root(a), BindingTable::Root(i)) => Arc::ptr_eq(&a.0, &b.roots[i].0),
            _ => false,
        }
    }

    fn range(&self, slot: usize) -> Range {
        match self {
            Self::Uniform(v) => v[slot],
            Self::Storage(v) => v[slot],
            _ => unreachable!("buffer table"),
        }
    }

    fn word(&self, slot: usize, lane: usize) -> u32 {
        match self {
            Self::Uniform(_) | Self::Storage(_) => {
                let range = self.range(slot);
                match lane {
                    0 => range.address as u32,
                    1 => (range.address >> 32) as u32,
                    2 => range.size as u32,
                    _ => 0,
                }
            }
            Self::Texture(v) | Self::Sampler(v) => handle_word(v[slot], lane),
            Self::Image(v) => handle_word(v[slot], lane),
            Self::Root(v) if lane == 0 => v[slot],
            Self::Root(_) => 0,
        }
    }
}

fn handle_word(value: u64, lane: usize) -> u32 {
    value.checked_shr((lane * 32) as u32).unwrap_or(0) as u32
}

pub(in crate::graphics) struct TableSources<'a> {
    table: BindingTable,
    parts: [Option<(u128, &'a Bindings)>; 2],
    deferred: bool,
}

impl<'a> TableSources<'a> {
    pub fn new(
        table: BindingTable,
        local: (u128, &'a Bindings),
        inherited: (u128, &'a Bindings),
        deferred: bool,
    ) -> Self {
        Self {
            table,
            parts: [local, inherited]
                .map(|(mask, bindings)| (mask != 0).then_some((mask, bindings))),
            deferred,
        }
    }

    pub(super) fn select(
        &self,
        input: &dyn BindingRead,
        count: u8,
        prior: Option<&Arc<Selected>>,
    ) -> Result<Option<Arc<Selected>>, BootFault> {
        let prior = prior.filter(|prior| {
            self.parts
                .iter()
                .zip(&prior.parts)
                .all(|(now, old)| match (now, old) {
                    (None, None) => true,
                    (Some((mask, b)), Some((previous, values))) => {
                        mask == previous && values.same(self.table, b)
                    }
                    _ => false,
                })
        });
        let previous = prior.map(|p| p.deferred.as_ref());
        let mut changed = None::<Vec<_>>;
        let mut matched = 0;
        if self.deferred {
            let masks = self.parts.map(|part| part.map_or(0, |(mask, _)| mask));
            input.deferred_words(self.table, count, masks, &mut |slot, word| {
                let row = (slot, word);
                if let Some(rows) = &mut changed {
                    rows.push(row);
                } else if previous.and_then(|rows| rows.get(matched)) == Some(&row) {
                    matched += 1;
                } else {
                    // Recover only the already-compared prefix; never resolve
                    // a submit-time address again to construct the product.
                    let rows = previous.unwrap_or_default();
                    let mut next = Vec::with_capacity(rows.len().max(matched + 1));
                    next.extend_from_slice(&rows[..matched]);
                    next.push(row);
                    changed = Some(next);
                }
            })?;
        }
        let deferred = match changed {
            Some(rows) => rows.into_boxed_slice(),
            None => match previous {
                Some(rows) if rows.len() == matched => return Ok(None),
                Some(rows) => rows[..matched].into(),
                None => Box::default(),
            },
        };
        if self.table == BindingTable::Storage
            && self
                .parts
                .iter()
                .flatten()
                .any(|(mask, b)| mask & u128::from(b.oversized_storage) != 0)
        {
            return Err(fault("NVN binding size exceeds driver ABI"));
        }
        Ok(Some(Arc::new(Selected {
            parts: self
                .parts
                .map(|part| part.map(|(mask, b)| (mask, Values::retain(self.table, b)))),
            deferred,
        })))
    }
}

pub(super) struct Selected {
    parts: [Option<(u128, Values)>; 2],
    deferred: Box<[(usize, u64)]>,
}

impl Selected {
    fn values(&self, slot: usize) -> Option<&Values> {
        self.parts
            .iter()
            .flatten()
            .find_map(|(mask, values)| (mask & (1 << slot) != 0).then_some(values))
    }

    pub fn word(&self, slot: usize, lane: usize) -> u32 {
        if !self.deferred.is_empty()
            && let Ok(index) = self.deferred.binary_search_by_key(&slot, |&(i, _)| i)
        {
            return handle_word(self.deferred[index].1, lane);
        }
        self.values(slot)
            .map_or(0, |values| values.word(slot, lane))
    }

    pub fn ranges(&self) -> impl Iterator<Item = Range> + '_ {
        let mut bits = self
            .parts
            .iter()
            .flatten()
            .fold(0u128, |mask, (bits, _)| mask | bits);
        std::iter::from_fn(move || {
            if bits == 0 {
                return None;
            }
            let slot = bits.trailing_zeros() as usize;
            bits &= bits - 1;
            Some(self.values(slot).unwrap().range(slot))
        })
    }
}
