use super::super::{MAX_STACK_MAPS, StackMap};
use super::support::{MIB, bare_at};
use crate::{
    ADDRESS_LIMIT, Error, GuestAddr, MemoryAttr, MemoryState, ModuleImage, PAGE_SIZE, Permission,
    SvcResult, info_id,
};

#[test]
fn heap_permission_and_query_results_match_memory_c() {
    let mut space = bare_at(0x10_0000, 0x20_0000, 0x30_0000, 0x40_0000, 8 * MIB);
    // mem_init places the alias after the stack/heap block. A block that
    // covers 0x40_0000 would hide the alias and the module from query.
    space.block_size = 0x30_0000;
    assert_eq!(
        space.set_heap_size(0x1000),
        Err(Error::HeapSize(SvcResult::INVALID_STATE))
    );
    assert_eq!(space.set_heap_size(0).unwrap().get(), 0x20_0000);
    space.heap_size = PAGE_SIZE;

    assert_eq!(
        space.map(
            GuestAddr::new(0x30_0001),
            GuestAddr::new(0x20_0000),
            PAGE_SIZE
        ),
        Ok(SvcResult::INVALID_ADDRESS)
    );
    assert_eq!(
        space.map(GuestAddr::new(0), GuestAddr::new(0x20_0000), PAGE_SIZE),
        Ok(SvcResult::INVALID_REGION)
    );
    assert_eq!(
        space.unmap(
            GuestAddr::new(0x30_0000),
            GuestAddr::new(0x20_0000),
            PAGE_SIZE
        ),
        Ok(SvcResult::INVALID_STATE)
    );
    for _ in 0..MAX_STACK_MAPS {
        space.stack_maps.push(StackMap {
            dst: 0x60_0000_0000,
            src: 0x60_0000_1000,
            size: PAGE_SIZE,
        });
    }
    assert_eq!(
        space.map(
            GuestAddr::new(0x30_0000),
            GuestAddr::new(0x20_0000),
            PAGE_SIZE
        ),
        Ok(SvcResult::INVALID_STATE)
    );

    space.alias_pages = vec![0, 1, 1, 0];
    let alias = space.query(GuestAddr::new(0x40_1000)).unwrap();
    assert_eq!(alias.base.get(), 0x40_1000);
    assert_eq!(alias.size, 2 * PAGE_SIZE);
    assert_eq!(alias.state, MemoryState::Normal);
    assert_eq!(alias.perm, Permission::ReadWrite);
    let free = space.query(GuestAddr::new(0x40_0000)).unwrap();
    assert_eq!(free.state, MemoryState::Free);
    assert_eq!(free.size, PAGE_SIZE);

    let pool = space.layout.pool;
    space.layout.pool = 0;
    assert_eq!(
        space.map_physical(GuestAddr::new(0x40_0000), PAGE_SIZE),
        Ok(SvcResult::LIMIT_REACHED)
    );
    assert_eq!(space.alias_pages[0], 0);
    space.layout.pool = pool;

    let above = space.query(GuestAddr::new(ADDRESS_LIMIT)).unwrap();
    assert_eq!(above.base.get(), ADDRESS_LIMIT);
    assert_eq!(above.size, 0u64.wrapping_sub(ADDRESS_LIMIT));
    assert_eq!(above.state, MemoryState::Inaccessible);
    let below = space.query(GuestAddr::new(0)).unwrap();
    assert_eq!(below.state, MemoryState::Free);
    assert_eq!(below.size, 0x10_0000);

    assert_eq!(space.info(1).unwrap(), None);
    assert_eq!(
        space.info(info_id::HEAP_REGION_ADDRESS).unwrap(),
        Some(0x20_0000)
    );
    assert_eq!(
        space.info(info_id::TOTAL_MEMORY_SIZE).unwrap(),
        Some(8 * MIB)
    );
    assert_eq!(
        space.info(info_id::SYSTEM_RESOURCE_SIZE_TOTAL).unwrap(),
        Some(32 << 20)
    );
    assert_eq!(
        space.info(info_id::SYSTEM_RESOURCE_SIZE_USED).unwrap(),
        Some(16_875_520)
    );
    assert_eq!(
        space.info(info_id::ALIAS_REGION_EXTRA_SIZE).unwrap(),
        Some(0)
    );
    let mut none = [];
    assert_eq!(
        space.written_pages(GuestAddr::new(0), PAGE_SIZE, &mut none),
        Ok(0)
    );
    let mut one = [GuestAddr::new(0)];
    assert_eq!(
        space.written_pages(GuestAddr::new(0), PAGE_SIZE, &mut one),
        Ok(u64::MAX)
    );

    space.mods_lo = 0x50_0000;
    space.mods_hi = 0x50_0000 + 3 * PAGE_SIZE;
    space
        .bind_modules(&[ModuleImage {
            name: "main",
            base: GuestAddr::new(0x50_0000),
            size: 3 * PAGE_SIZE,
            text_end: 0x800,
            data_off: 2 * PAGE_SIZE,
        }])
        .unwrap();
    let code = space.query(GuestAddr::new(0x50_0100)).unwrap();
    assert_eq!(code.state, MemoryState::Code);
    assert_eq!(code.perm, Permission::ReadExecute);
    assert_eq!(code.size, PAGE_SIZE);
    let ro = space.query(GuestAddr::new(0x50_1000)).unwrap();
    assert_eq!(ro.perm, Permission::Read);
    assert_eq!(ro.base.get(), 0x50_1000);
    let data = space.query(GuestAddr::new(0x50_2000)).unwrap();
    assert_eq!(data.state, MemoryState::CodeData);
    assert_eq!(data.perm, Permission::ReadWrite);

    assert_eq!(
        space.set_permission(GuestAddr::new(0x50_2001), PAGE_SIZE, Permission::Read),
        Ok(SvcResult::INVALID_ADDRESS)
    );
    assert_eq!(
        space.set_permission(
            GuestAddr::new(0x50_2000),
            PAGE_SIZE,
            Permission::ReadExecute
        ),
        Ok(SvcResult::INVALID_NEW_PERMISSION)
    );
    assert_eq!(
        space.set_attribute(
            GuestAddr::new(0x50_2000),
            PAGE_SIZE,
            MemoryAttr::PERMISSION_LOCKED,
            MemoryAttr::PERMISSION_LOCKED,
        ),
        Ok(SvcResult::OK)
    );
    assert_eq!(
        space.set_permission(GuestAddr::new(0x50_2000), PAGE_SIZE, Permission::None),
        Ok(SvcResult::INVALID_STATE)
    );
    let locked = space.query(GuestAddr::new(0x50_2000)).unwrap();
    assert_eq!(locked.attr, MemoryAttr::PERMISSION_LOCKED);
    assert_eq!(locked.perm, Permission::ReadWrite);

    assert_eq!(space.kernel_free(GuestAddr::new(0), 16), Ok(()));
    assert!(matches!(
        space.kernel_free(GuestAddr::new(0x1000), 16),
        Err(Error::NotKernel { .. })
    ));
    assert!(matches!(
        space.kernel_alloc(16, 3),
        Err(Error::BadAlign { align: 3 })
    ));
    assert!(matches!(
        space.kernel_alloc(1 << 40, 1),
        Err(Error::TooLarge { .. })
    ));
    assert_eq!(space.kernel_alloc(128, 1), Err(Error::Exhausted));
    assert_eq!(space.freeze(GuestAddr::new(1)), Ok(false));
    assert_eq!(space.frozen(GuestAddr::new(0x10_0000)), Ok(false));
}
