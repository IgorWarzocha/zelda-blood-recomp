use std::time::{Duration, Instant};

use super::super::freeze::thaw_held;
use super::super::AddressSpace;
use super::support::{claim, fixture, MIB};
use crate::host::HostMap;
use crate::{
    GuestAddr, GuestLayout, ModuleImage, Permission, Range, SvcResult, ADDRESS_LIMIT, HOSTFN_BASE,
    HOSTFN_SIZE, KERNEL_BASE, KERNEL_SIZE, PAGE_SIZE,
};

#[test]
fn thaw_hold_lasts_five_seconds() {
    let then = Instant::now();
    assert!(thaw_held(then, then + Duration::from_millis(4999)));
    assert!(!thaw_held(then, then + Duration::from_millis(5000)));
    assert!(thaw_held(then + Duration::from_millis(1), then));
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
