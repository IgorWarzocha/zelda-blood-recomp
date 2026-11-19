//! Only fixed launch operands are lowered here. Address arithmetic for indirect
//! work belongs to the ordered consumer, not the recording thread.
use std::num::NonZeroU32;

#[derive(Clone, Copy, Debug)]
pub struct Draw {
    pub primitive: i32,
    pub count: u32,
    pub instances: u32,
    pub first: u32,
    pub base_vertex: i32,
    pub first_instance: u32,
    pub index: Option<(u64, i32)>,
}

#[derive(Clone, Copy)]
pub enum Launch {
    Draw(Draw),
    Dispatch([u32; 3]),
    Invalid,
}

impl Launch {
    pub fn draw(
        primitive: i32,
        count: i32,
        instances: i32,
        first: i32,
        base_vertex: i32,
        first_instance: i32,
        index: Option<(u64, i32)>,
    ) -> Self {
        match [count, instances, first, first_instance].map(u32::try_from) {
            [Ok(count), Ok(instances), Ok(first), Ok(first_instance)] => Self::Draw(Draw {
                primitive,
                count,
                instances: instances.max(1),
                first,
                base_vertex,
                first_instance,
                index,
            }),
            _ => Self::Invalid,
        }
    }
    pub fn dispatch(groups: [i32; 3]) -> Self {
        match groups.map(u32::try_from) {
            [Ok(x), Ok(y), Ok(z)] => Self::Dispatch([x, y, z]),
            _ => Self::Invalid,
        }
    }
}

/// One dense entry per executable cursor. The original record supplies
/// provenance and unmodified typed operands. Only lowered operands need
/// additional storage; a setter does not pay for a full draw payload.
pub struct Tape<L> {
    entries: Vec<(u32, Option<NonZeroU32>)>,
    launches: Vec<L>,
}

impl<L> Default for Tape<L> {
    fn default() -> Self {
        Self {
            entries: Vec::new(),
            launches: Vec::new(),
        }
    }
}

impl<L> Tape<L> {
    pub fn emit(&mut self, source: usize, launch: Option<L>) {
        let operand = launch.map(|launch| {
            self.launches.push(launch);
            NonZeroU32::new(
                self.launches
                    .len()
                    .try_into()
                    .expect("draw stream exhausted"),
            )
            .unwrap()
        });
        self.entries
            .push((source.try_into().expect("record block exhausted"), operand));
    }
    pub fn len(&self) -> usize {
        self.entries.len()
    }
    pub fn source(&self, cursor: usize) -> Option<usize> {
        self.entries.get(cursor).map(|e| e.0 as usize)
    }
    pub fn at(&self, cursor: usize) -> Option<(usize, Option<&L>)> {
        let &(source, operand) = self.entries.get(cursor)?;
        Some((
            source as usize,
            operand.map(|n| &self.launches[n.get() as usize - 1]),
        ))
    }
}
