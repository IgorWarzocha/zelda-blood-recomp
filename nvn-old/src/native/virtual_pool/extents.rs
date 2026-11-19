//! Disjoint byte-addressed mappings; adjacent linear physical runs coalesce.
use super::BTreeMap;

#[derive(Clone, Copy)]
pub(super) struct Mapping {
    pub pool: u64,
    pub serial: u64,
    pub offset: u64,
    pub size: u64,
}

#[derive(Clone, Default)]
pub(super) struct Extents(BTreeMap<u64, Mapping>);

impl Extents {
    pub fn at(&self, offset: u64) -> Option<(u64, Mapping)> {
        self.0
            .range(..=offset)
            .next_back()
            .filter(|(start, mapping)| offset - **start < mapping.size)
            .map(|(&start, &mapping)| (start, mapping))
    }

    fn split(&mut self, offset: u64) {
        let Some((start, mapping)) = self.at(offset) else {
            return;
        };
        if start == offset {
            return;
        }
        let left = offset - start;
        self.0.get_mut(&start).unwrap().size = left;
        self.0.insert(
            offset,
            Mapping {
                offset: mapping.offset + left,
                size: mapping.size - left,
                ..mapping
            },
        );
    }

    pub fn replace(&mut self, start: u64, size: u64, mapping: Option<Mapping>) {
        // Callers validate the whole transaction and arithmetic before mutation.
        let end = start + size;
        self.split(start);
        self.split(end);
        let removed: Vec<_> = self.0.range(start..end).map(|(&key, _)| key).collect();
        for key in removed {
            self.0.remove(&key);
        }
        let Some(mut mapping) = mapping else {
            return;
        };
        let mut base = start;
        if let Some((&previous, &left)) = self.0.range(..start).next_back() {
            if previous + left.size == start && linear(left, mapping) {
                self.0.remove(&previous);
                base = previous;
                mapping.offset = left.offset;
                mapping.size += left.size;
            }
        }
        if let Some(&right) = self.0.get(&end) {
            if linear(mapping, right) {
                self.0.remove(&end);
                mapping.size += right.size;
            }
        }
        self.0.insert(base, mapping);
    }

    pub fn retire(&mut self, serial: u64) -> bool {
        let before = self.0.len();
        self.0.retain(|_, mapping| mapping.serial != serial);
        before != self.0.len()
    }
}

fn linear(left: Mapping, right: Mapping) -> bool {
    left.pool == right.pool
        && left.serial == right.serial
        && left.offset + left.size == right.offset
}
