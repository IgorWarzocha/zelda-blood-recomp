//! The scene slot owns two access views of its private compaction storage.
//! Neither view borrows guest-byte authority or another execution's arguments.
use super::*;
use nvn::page_table::{LARGE_PAGE_SIZE, PAGE_SIZE, PTE_READ, PTE_WRITE};

const LIST: u64 = 0x0;

pub(crate) struct SceneCompaction {
    counter_va: u64,
    classify: Directory,
    resolve: Directory,
}

struct Directory {
    table: Arc<nvn::PageTable>,
    table_uses: Vec<PhysicalUse>,
    slots: [PhysicalUse; 2],
}

impl SceneCompaction {
    pub(crate) fn new(
        device: &Device,
        list: &PhysicalSlice,
        counter: &PhysicalSlice,
    ) -> Result<Self, BootFault> {
        if ![list, counter]
            .into_iter()
            .all(|span| span.is_private_data() && span.address() & 0xFFF == 0 && span.size() != 0)
            || list.size() & 0xFFF != 0
            || list.size() > u64::from(u32::MAX)
            || counter.size() != 8
            || (list.address() < counter.address().saturating_add(PAGE_SIZE)
                && counter.address() < list.address().saturating_add(list.size()))
        {
            return Err(fault(
                "FSR compaction requires disjoint 4 KiB-aligned private list and counter spans",
            ));
        }
        let list_l1_count = list.size().div_ceil(LARGE_PAGE_SIZE).max(1);
        let counter_va = list_l1_count << 24;
        let l1_entries = u32::try_from(list_l1_count + 1).map_err(fault)?;
        let directory = |perms: [u64; 2]| -> Result<Directory, BootFault> {
            let table = device
                .tiny_page_table(
                    l1_entries,
                    &[
                        (LIST, list.address(), list.size(), perms[0]),
                        (counter_va, counter.address(), PAGE_SIZE, perms[1]),
                    ],
                )
                .map_err(fault)?;
            let table_uses = table.physical_uses();
            let slots = [list, counter];
            Ok(Directory {
                table,
                table_uses,
                slots: std::array::from_fn(|index| PhysicalUse {
                    range: slots[index].clone(),
                    write: perms[index] & PTE_WRITE != 0,
                    read_role: nvn::PhysicalReadRole::Private,
                }),
            })
        };
        Ok(Self {
            counter_va,
            classify: directory([PTE_WRITE, PTE_READ | PTE_WRITE])?,
            resolve: directory([PTE_READ, PTE_READ])?,
        })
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
        for (offset, token) in offsets.into_iter().zip([LIST, self.counter_va]) {
            driver
                .get_mut(offset..offset + 8)
                .ok_or_else(|| fault("FSR private compaction pointer outside C0"))?
                .copy_from_slice(&token.to_le_bytes());
        }
        root.memory_address = directory.table.address();
        root.memory_count = directory.table.page_count();
        root.hint_address = 0;
        root.hint_count = 0;
        uses.extend(
            directory
                .slots
                .iter()
                .chain(directory.table_uses.iter())
                .cloned(),
        );
        Ok(())
    }
}
