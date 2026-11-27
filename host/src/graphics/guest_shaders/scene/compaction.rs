//! The scene slot owns two access views of its private compaction storage.
//! Neither view borrows guest-byte authority or another execution's arguments.
use super::*;

const LIST: u64 = 0xff00_0000_0000_0000;
const COUNTER: u64 = 0xff00_0001_0000_0000;

pub(crate) struct SceneCompaction {
    classify: Directory,
    resolve: Directory,
}

struct Directory {
    table: PhysicalUse,
    slots: [PhysicalUse; 2],
}

impl SceneCompaction {
    pub(crate) fn new(
        device: &Device,
        list: &PhysicalSlice,
        counter: &PhysicalSlice,
    ) -> Result<Self, BootFault> {
        if ![list, counter].into_iter().all(|span| {
            span.is_private_data()
                && span.address().is_multiple_of(4)
                && span.size() != 0
                && span.size().is_multiple_of(4)
        }) || list.size() > u64::from(u32::MAX)
            || counter.size() != 8
            || (list.address() < counter.address().saturating_add(counter.size())
                && counter.address() < list.address().saturating_add(list.size()))
        {
            return Err(fault(
                "FSR compaction requires disjoint private list and counter spans",
            ));
        }
        let directory = |access: [u32; 2]| -> Result<Directory, BootFault> {
            let slots = [list, counter];
            let spans = std::array::from_fn::<_, 2, _>(|index| n::MemorySpan {
                guest: [LIST, COUNTER][index],
                physical: slots[index].address(),
                bytes: slots[index].size(),
                access: access[index],
            });
            let table = device.constant(&roots::span_bytes(&spans)).map_err(fault)?;
            Ok(Directory {
                table: PhysicalUse {
                    range: table,
                    write: false,
                    read_role: nvn::PhysicalReadRole::Private,
                },
                slots: std::array::from_fn(|index| PhysicalUse {
                    range: slots[index].clone(),
                    write: access[index] & n::ACCESS_WRITE != 0,
                    read_role: nvn::PhysicalReadRole::Private,
                }),
            })
        };
        Ok(Self {
            classify: directory([n::ACCESS_WRITE, n::ACCESS_READ | n::ACCESS_WRITE])?,
            resolve: directory([n::ACCESS_READ; 2])?,
        })
    }

    pub(crate) fn operands(&self) -> [&PhysicalSlice; 2] {
        self.classify.slots.each_ref().map(|use_| &use_.range)
    }

    pub(super) fn bind(
        &self,
        stage: Stage,
        driver: &mut [u8],
        root: &mut n::RootState,
        uses: &mut Vec<PhysicalUse>,
    ) -> Result<(), BootFault> {
        let (directory, offsets) = match stage {
            Stage::TileClassify => (&self.classify, [0x110, 0x120]),
            Stage::TileResolve => (&self.resolve, [0x1c0, 0x130]),
            _ => return Err(fault("FSR compaction bound outside its exact stage")),
        };
        for (offset, token) in offsets.into_iter().zip([LIST, COUNTER]) {
            driver
                .get_mut(offset..offset + 8)
                .ok_or_else(|| fault("FSR private compaction pointer outside C0"))?
                .copy_from_slice(&token.to_le_bytes());
        }
        root.memory_address = directory.table.range.address();
        root.memory_count = 2;
        root.hint_address = 0;
        root.hint_count = 0;
        uses.extend(
            directory
                .slots
                .iter()
                .chain(std::iter::once(&directory.table))
                .cloned(),
        );
        Ok(())
    }
}
