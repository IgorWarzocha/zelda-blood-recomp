#![allow(unsafe_code)]

use std::time::{Duration, Instant};

use super::{AddressSpace, StackMap, MAX_STACK_MAPS};
use crate::host::HostMap;
use crate::{
    info_id, Error, GuestAddr, GuestLayout, MemoryAttr, MemoryState, ModuleImage, Permission,
    Phase, Range, SvcResult, ADDRESS_LIMIT, HOSTFN_BASE, HOSTFN_SIZE, KERNEL_BASE, KERNEL_SIZE,
    MODULE_WINDOW_BASE, PAGE_SIZE,
};

const MIB: u64 = 1 << 20;

fn bare_at(base: u64, heap: u64, stack: u64, alias: u64, pool: u64) -> AddressSpace {
    let layout = GuestLayout {
        aslr: Range {
            base: GuestAddr::new(base),
            size: ADDRESS_LIMIT - base,
        },
        stack: Range {
            base: GuestAddr::new(stack),
            size: PAGE_SIZE,
        },
        heap: Range {
            base: GuestAddr::new(heap),
            size: 4 * MIB,
        },
        alias: Range {
            base: GuestAddr::new(alias),
            size: 4 * PAGE_SIZE,
        },
        kernel: Range {
            base: KERNEL_BASE,
            size: 64,
        },
        hostfn: Range {
            base: HOSTFN_BASE,
            size: HOSTFN_SIZE,
        },
        pool,
    };
    AddressSpace::bare(layout, 8 * MIB, alias, alias)
}

#[test]
fn guest_address_is_the_host_address() {
    let addr = GuestAddr::new(0x70_0000_1234);
    assert_eq!(addr.as_host_ptr() as u64, addr.get());
    assert_eq!(AddressSpace::unreserved().phase(), Phase::Unreserved);
    assert_eq!(AddressSpace::unreserved().layout(), Err(Error::Unreserved));
}

#[test]
fn read_of_unmapped_memory_fails_without_faulting() {
    let space = AddressSpace::unreserved();
    let mut buf = [0u8; 4];
    assert!(matches!(
        space.read(GuestAddr::new(0), &mut buf),
        Err(Error::Unreadable { addr: 0, size: 4 })
    ));
}

#[test]
fn write_refuses_a_page_that_would_fault() {
    let mut space = AddressSpace::unreserved();
    assert!(matches!(
        space.write(GuestAddr::new(0x1000), &[1, 2, 3, 4]),
        Err(Error::NotWritable {
            addr: 0x1000,
            size: 4
        })
    ));
}

#[test]
fn placement_follows_the_c_search() {
    let modules = MODULE_WINDOW_BASE.get();
    let low = super::low_candidates(modules);
    assert_eq!(low.first().copied(), Some(0x1_0000_0000));
    assert_eq!(low.last().copied(), Some(0x6C_0000_0000));
    assert_eq!(low.len(), 429);
    assert!(super::low_candidates(0x1_0000_0000).is_empty());

    let alias = super::alias_candidates(0x1_0000_0000, modules);
    assert_eq!(alias.first().copied(), Some(0x5_0000_0000));
    assert_eq!(alias.last().copied(), Some(0x60_0000_0000));
    assert_eq!(alias.len(), 92);
    assert!(alias.iter().all(|at| at % 0x1_0000_0000 == 0));

    let planned = super::planned_layout(0x1_0000_0000, 0x5_0000_0000, 9 * (1 << 30));
    assert_eq!(planned.stack.base.get(), 0x1_1000_0000);
    assert_eq!(planned.stack.size, 0x1000_0000);
    assert_eq!(planned.heap.base.get(), 0x1_3000_0000);
    assert_eq!(planned.heap.size, 12 * (1 << 30));
    assert_eq!(planned.aslr.size, ADDRESS_LIMIT - 0x1_0000_0000);
    assert_eq!(planned.alias.base.get(), 0x5_0000_0000);
    assert_eq!(planned.alias.size, 64 * (1 << 30));
    assert_eq!(planned.kernel.base, KERNEL_BASE);
    assert_eq!(planned.kernel.size, KERNEL_SIZE);
}

#[test]
fn module_window_ends_on_a_64_kib_boundary() {
    assert!(super::module_window(&[]).is_err());
    let (lo, hi) = super::module_window(&[Range {
        base: MODULE_WINDOW_BASE,
        size: 0x1000,
    }])
    .unwrap();
    assert_eq!(lo, MODULE_WINDOW_BASE.get());
    assert_eq!(hi, 0x70_0001_0000);

    let (lo, hi) = super::module_window(&[Range {
        base: MODULE_WINDOW_BASE,
        size: KERNEL_BASE.get() - MODULE_WINDOW_BASE.get(),
    }])
    .unwrap();
    assert_eq!(lo, MODULE_WINDOW_BASE.get());
    assert_eq!(hi, KERNEL_BASE.get());
    assert!(super::module_window(&[Range {
        base: KERNEL_BASE,
        size: PAGE_SIZE,
    }])
    .is_err());
}

#[test]
fn reserve_rejects_an_empty_pool_before_mapping() {
    let mut space = AddressSpace::unreserved();
    let modules = [Range {
        base: MODULE_WINDOW_BASE,
        size: PAGE_SIZE,
    }];
    assert_eq!(space.reserve(&modules, Some(0), 0), Err(Error::Pool));
    assert_eq!(space.phase(), Phase::Unreserved);
    assert_eq!(space.reserve(&[], None, 0), Err(Error::Window));
    assert_eq!(space.reserve(&modules, None, u64::MAX), Err(Error::Pool));
}

#[test]
fn heap_permission_and_query_results_match_memory_c() {
    let mut space = bare_at(0x10_0000, 0x20_0000, 0x30_0000, 0x40_0000, 8 * MIB);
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

#[test]
fn thaw_hold_lasts_five_seconds() {
    let then = Instant::now();
    assert!(super::thaw_held(then, then + Duration::from_millis(4999)));
    assert!(!super::thaw_held(then, then + Duration::from_millis(5000)));
    assert!(super::thaw_held(then + Duration::from_millis(1), then));
}

struct Fixture {
    space: AddressSpace,
    heap: u64,
    stack: u64,
    alias: u64,
    kernel: u64,
    module: u64,
}

fn claim(host: &mut HostMap, len: u64, watch: bool) -> u64 {
    let mut at = 0x2_0000_0000u64;
    for _ in 0..64 {
        let fits = at.checked_add(len).is_some_and(|end| end <= ADDRESS_LIMIT);
        if fits && host.reserve(at, len, watch).is_ok() {
            return at;
        }
        at = at.checked_add(0x4000_0000).expect("address walk");
    }
    panic!("no free virtual range of {len:#x} bytes");
}

fn fixture() -> Fixture {
    let mut host = HostMap::default();
    let block = claim(&mut host, 8 * MIB, true);
    let alias = claim(&mut host, 4 * PAGE_SIZE, true);
    let kernel = claim(&mut host, 128 * 1024, false);
    let module = claim(&mut host, 2 * PAGE_SIZE, false);
    let layout = GuestLayout {
        aslr: Range {
            base: GuestAddr::new(block),
            size: ADDRESS_LIMIT - block,
        },
        stack: Range {
            base: GuestAddr::new(block),
            size: 2 * MIB,
        },
        heap: Range {
            base: GuestAddr::new(block + 2 * MIB),
            size: 4 * MIB,
        },
        alias: Range {
            base: GuestAddr::new(alias),
            size: 4 * PAGE_SIZE,
        },
        kernel: Range {
            base: GuestAddr::new(kernel),
            size: 128 * 1024,
        },
        hostfn: Range {
            base: HOSTFN_BASE,
            size: HOSTFN_SIZE,
        },
        pool: 1 << 30,
    };
    Fixture {
        space: AddressSpace::adopt(layout, 8 * MIB, module, module + 2 * PAGE_SIZE, host),
        heap: block + 2 * MIB,
        stack: block,
        alias,
        kernel,
        module,
    }
}

fn pattern(len: usize) -> Vec<u8> {
    (0..len).map(|index| (index * 17 + 3) as u8).collect()
}

#[test]
fn map_read_and_write_use_the_host_address() {
    let mut fix = fixture();
    let heap = GuestAddr::new(fix.heap);
    let stack = GuestAddr::new(fix.stack);
    fix.space.set_heap_size(4 * MIB).unwrap();
    let bytes = pattern(PAGE_SIZE as usize);
    fix.space.write(heap, &bytes).unwrap();

    let host_bytes = unsafe { std::slice::from_raw_parts(heap.as_host_ptr(), bytes.len()) };
    assert_eq!(host_bytes, bytes.as_slice());
    let mut out = vec![0u8; bytes.len()];
    fix.space.read(heap, &mut out).unwrap();
    assert_eq!(out, bytes);

    let misaligned = GuestAddr::new(fix.heap + PAGE_SIZE + 1);
    unsafe {
        misaligned.store_u16(0xabcd);
        assert_eq!(misaligned.load_u16(), 0xabcd);
    }
    let mut pair = [0u8; 2];
    fix.space.read(misaligned, &mut pair).unwrap();
    assert_eq!(pair, [0xcd, 0xab]);

    let before = fix.space.query(stack).unwrap();
    assert_eq!(before.state, MemoryState::Free);
    assert_eq!(
        fix.space.map(stack, heap, PAGE_SIZE).unwrap(),
        SvcResult::OK
    );
    let moved = unsafe { std::slice::from_raw_parts(stack.as_host_ptr(), bytes.len()) };
    assert_eq!(moved, bytes.as_slice());
    assert!(fix.space.read(heap, &mut out).is_err());
    assert!(fix.space.write(heap, &bytes).is_err());
    let stacked = fix.space.query(stack).unwrap();
    assert_eq!(stacked.state, MemoryState::Stack);
    assert_eq!(stacked.base, stack);
    assert_eq!(stacked.size, PAGE_SIZE);
    let source = fix.space.query(heap).unwrap();
    assert_eq!(source.state, MemoryState::Normal);
    assert_eq!(source.perm, Permission::None);
    assert_eq!(source.attr, MemoryAttr::STACK_SOURCE);
    let clipped = fix
        .space
        .query(GuestAddr::new(fix.stack + PAGE_SIZE))
        .unwrap();
    assert_eq!(clipped.base.get(), fix.stack + PAGE_SIZE);
    assert_eq!(clipped.state, MemoryState::Free);

    assert_eq!(
        fix.space.map(stack, heap, PAGE_SIZE).unwrap(),
        SvcResult::INVALID_REGION
    );
    let replaced = pattern(32);
    fix.space.write(stack, &replaced).unwrap();
    assert_eq!(
        fix.space.unmap(stack, heap, PAGE_SIZE).unwrap(),
        SvcResult::OK
    );
    fix.space.read(heap, &mut out[..32]).unwrap();
    assert_eq!(&out[..32], replaced.as_slice());
    assert!(fix.space.read(stack, &mut out[..32]).is_err());

    let upper = GuestAddr::new(fix.heap + 2 * MIB);
    fix.space.write(upper, &[0x5a]).unwrap();
    fix.space.set_heap_size(2 * MIB).unwrap();
    assert!(fix.space.read(upper, &mut out[..1]).is_err());
    fix.space.set_heap_size(4 * MIB).unwrap();
    let mut zero = [0xffu8];
    fix.space.read(upper, &mut zero).unwrap();
    assert_eq!(zero, [0]);
}

#[test]
fn physical_map_keeps_pages_that_are_already_mapped() {
    let mut fix = fixture();
    let first = GuestAddr::new(fix.alias);
    let both = 2 * PAGE_SIZE;
    assert_eq!(
        fix.space.map_physical(first, PAGE_SIZE).unwrap(),
        SvcResult::OK
    );
    fix.space.write(first, &[0xab, 0xcd]).unwrap();
    assert_eq!(fix.space.map_physical(first, both).unwrap(), SvcResult::OK);
    let mut buf = [0u8; 2];
    fix.space.read(first, &mut buf).unwrap();
    assert_eq!(buf, [0xab, 0xcd]);
    let mut fresh = [0xffu8; 2];
    fix.space
        .read(GuestAddr::new(fix.alias + PAGE_SIZE), &mut fresh)
        .unwrap();
    assert_eq!(fresh, [0, 0]);
    assert_eq!(
        fix.space.info(info_id::USED_MEMORY_SIZE).unwrap(),
        Some(both)
    );

    fix.space.set_heap_size(2 * MIB).unwrap();
    let stack = GuestAddr::new(fix.stack);
    fix.space.write(first, &pattern(32)).unwrap();
    assert_eq!(
        fix.space.map(stack, first, PAGE_SIZE).unwrap(),
        SvcResult::OK
    );
    assert_eq!(
        fix.space.unmap_physical(first, PAGE_SIZE).unwrap(),
        SvcResult::INVALID_REGION
    );
    assert_eq!(
        fix.space.unmap(stack, first, PAGE_SIZE).unwrap(),
        SvcResult::OK
    );
    assert_eq!(
        fix.space.unmap_physical(first, both).unwrap(),
        SvcResult::OK
    );
    assert!(fix.space.read(first, &mut buf).is_err());
    assert_eq!(
        fix.space.info(info_id::USED_MEMORY_SIZE).unwrap(),
        Some(2 * MIB)
    );
}

#[test]
fn module_permission_changes_the_host_mapping() {
    let mut fix = fixture();
    let data = GuestAddr::new(fix.module + PAGE_SIZE);
    fix.space
        .bind_modules(&[ModuleImage {
            name: "main",
            base: GuestAddr::new(fix.module),
            size: 2 * PAGE_SIZE,
            text_end: 0x100,
            data_off: PAGE_SIZE,
        }])
        .unwrap();
    let code = fix.space.query(GuestAddr::new(fix.module)).unwrap();
    assert_eq!(code.perm, Permission::ReadExecute);
    let mut buf = [0u8; 1];
    assert!(fix
        .space
        .read(GuestAddr::new(fix.module), &mut buf)
        .is_err());

    assert_eq!(
        fix.space
            .set_permission(data, PAGE_SIZE, Permission::ReadWrite)
            .unwrap(),
        SvcResult::OK
    );
    fix.space.write(data, &[7, 8, 9]).unwrap();
    assert_eq!(
        fix.space
            .set_permission(data, PAGE_SIZE, Permission::Read)
            .unwrap(),
        SvcResult::OK
    );
    assert!(fix.space.write(data, &[1]).is_err());
    let mut got = [0u8; 3];
    fix.space.read(data, &mut got).unwrap();
    assert_eq!(got, [7, 8, 9]);
}

#[test]
fn kernel_blocks_are_zeroed_and_the_free_list_is_intrusive() {
    let mut fix = fixture();
    let first = fix.space.kernel_alloc(64, 64).unwrap();
    let second = fix.space.kernel_alloc(64, 64).unwrap();
    assert_eq!(first.get() % 64, 0);
    assert_eq!(second.get(), first.get() + 64);
    let bytes = unsafe { std::slice::from_raw_parts(first.as_host_ptr(), 64) };
    assert_eq!(bytes, &[0u8; 64]);
    assert_eq!(first.as_host_ptr() as u64, first.get());

    fix.space.kernel_free(first, 64).unwrap();
    assert_eq!(unsafe { first.load_u64() }, 0);
    fix.space.kernel_free(second, 64).unwrap();
    assert_eq!(unsafe { second.load_u64() }, first.get());
    let again = fix.space.kernel_alloc(64, 64).unwrap();
    assert_eq!(again, second);
    assert_eq!(
        unsafe { std::slice::from_raw_parts(again.as_host_ptr(), 8) },
        &[0u8; 8]
    );

    let aligned = fix.space.kernel_alloc(1, 4096).unwrap();
    assert_eq!(aligned.get() % 4096, 0);
    assert_eq!(fix.space.layout().unwrap().kernel.base.get(), fix.kernel);
}

#[test]
fn writes_through_the_address_space_are_watched() {
    let mut fix = fixture();
    fix.space.set_heap_size(4 * MIB).unwrap();
    let high = GuestAddr::new(fix.heap + PAGE_SIZE);
    let low = GuestAddr::new(fix.heap);
    fix.space.write(high, &[1]).unwrap();
    fix.space.write(low, &[2]).unwrap();
    let mut slots = [GuestAddr::new(0); 1];
    assert_eq!(
        fix.space
            .written_peek(low, 2 * PAGE_SIZE, &mut slots)
            .unwrap(),
        1
    );
    assert_eq!(slots[0], low);
    assert_eq!(
        fix.space
            .written_pages(low, 2 * PAGE_SIZE, &mut slots)
            .unwrap(),
        1
    );
    assert_eq!(slots[0], low);
    assert_eq!(
        fix.space
            .written_pages(low, 2 * PAGE_SIZE, &mut slots)
            .unwrap(),
        1
    );
    assert_eq!(slots[0], high);
    assert_eq!(
        fix.space
            .written_peek(low, 2 * PAGE_SIZE, &mut slots)
            .unwrap(),
        0
    );
}

#[test]
fn freeze_makes_a_region_unwritable_until_thaw() {
    let mut host = HostMap::default();
    let base = claim(&mut host, 2 * MIB, true);
    let layout = GuestLayout {
        aslr: Range {
            base: GuestAddr::new(base),
            size: ADDRESS_LIMIT - base,
        },
        stack: Range {
            base: GuestAddr::new(base),
            size: PAGE_SIZE,
        },
        heap: Range {
            base: GuestAddr::new(base),
            size: 2 * MIB,
        },
        alias: Range {
            base: GuestAddr::new(0),
            size: 0,
        },
        kernel: Range {
            base: KERNEL_BASE,
            size: KERNEL_SIZE,
        },
        hostfn: Range {
            base: HOSTFN_BASE,
            size: HOSTFN_SIZE,
        },
        pool: 1 << 30,
    };
    let mut space = AddressSpace::adopt(layout, 2 * MIB, 0, 0, host);
    let addr = GuestAddr::new(base);
    space.set_heap_size(2 * MIB).unwrap();
    assert_eq!(space.freeze(addr), Ok(true));
    assert_eq!(space.frozen(GuestAddr::new(base + 16)), Ok(true));
    assert!(space.write(addr, &[1]).is_err());
    assert_eq!(space.write_fault(addr).unwrap(), true);
    space.write(addr, &[1]).unwrap();
    space.thaw(addr, 2 * MIB).unwrap();
    assert_eq!(space.freeze(addr), Ok(false));
    space.write(addr, &[2]).unwrap();
    let stats = space.freeze_stats().unwrap();
    assert_eq!(stats.freezes, 1);
    assert_eq!(stats.fault_thaws, 1);
    assert_eq!(stats.other_thaws, 0);
    let again = space.freeze_stats().unwrap();
    assert_eq!(again.freezes, 0);
    assert_eq!(again.fault_thaws, 0);
}
