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

#[derive(Default)]
pub struct Tape {
    offsets: Vec<Option<NonZeroU32>>,
    launches: Vec<Launch>,
}

impl Tape {
    pub fn emit(&mut self, cursor: usize, launch: Launch) {
        self.launches.push(launch);
        self.offsets.resize(cursor + 1, None);
        self.offsets[cursor] = NonZeroU32::new(
            self.launches
                .len()
                .try_into()
                .expect("draw stream exhausted"),
        );
    }
    pub fn at(&self, cursor: usize) -> Option<&Launch> {
        self.launches
            .get(self.offsets.get(cursor)?.as_ref()?.get() as usize - 1)
    }
}
