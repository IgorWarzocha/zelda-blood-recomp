use super::super::place::{alias_candidates, low_candidates, module_window, planned_layout};
use super::super::AddressSpace;
use crate::{
    Error, GuestAddr, Phase, Range, ADDRESS_LIMIT, KERNEL_BASE, KERNEL_SIZE, MODULE_WINDOW_BASE,
    PAGE_SIZE,
};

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
    let low = low_candidates(modules);
    assert_eq!(low.first().copied(), Some(0x1_0000_0000));
    assert_eq!(low.last().copied(), Some(0x6C_0000_0000));
    assert_eq!(low.len(), 429);
    assert!(low_candidates(0x1_0000_0000).is_empty());

    let alias = alias_candidates(0x1_0000_0000, modules);
    assert_eq!(alias.first().copied(), Some(0x5_0000_0000));
    assert_eq!(alias.last().copied(), Some(0x60_0000_0000));
    assert_eq!(alias.len(), 92);
    assert!(alias.iter().all(|at| at % 0x1_0000_0000 == 0));

    let planned = planned_layout(0x1_0000_0000, 0x5_0000_0000, 9 * (1 << 30));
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
    assert!(module_window(&[]).is_err());
    let (lo, hi) = module_window(&[Range {
        base: MODULE_WINDOW_BASE,
        size: 0x1000,
    }])
    .unwrap();
    assert_eq!(lo, MODULE_WINDOW_BASE.get());
    assert_eq!(hi, 0x70_0001_0000);

    let (lo, hi) = module_window(&[Range {
        base: MODULE_WINDOW_BASE,
        size: KERNEL_BASE.get() - MODULE_WINDOW_BASE.get(),
    }])
    .unwrap();
    assert_eq!(lo, MODULE_WINDOW_BASE.get());
    assert_eq!(hi, KERNEL_BASE.get());
    assert!(module_window(&[Range {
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
