use super::super::AddressSpace;
use super::super::place::module_window;
use crate::{Error, GuestAddr, KERNEL_BASE, MODULE_WINDOW_BASE, PAGE_SIZE, Phase, Range};

#[test]
fn read_of_unmapped_memory_fails_without_faulting() {
    let space = AddressSpace::unreserved();
    let mut buf = [0u8; 4];
    assert!(matches!(
        space.read(GuestAddr::new(0), &mut buf),
        Err(Error::Unreadable { addr: 0, size: 4 })
    ));
    // A readable process pointer is not automatically guest-owned memory.
    let host_bytes = Box::new([1u8, 2, 3, 4]);
    let host = GuestAddr::new(host_bytes.as_ptr() as u64);
    assert!(!space.readable(host, 4));
    assert!(space.read(host, &mut buf).is_err());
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
    assert!(
        module_window(&[Range {
            base: KERNEL_BASE,
            size: PAGE_SIZE,
        }])
        .is_err()
    );
}

#[test]
fn reserve_rejects_an_empty_pool_before_mapping() {
    let mut space = AddressSpace::unreserved();
    assert_eq!(space.layout(), Err(Error::Unreserved));
    let modules = [Range {
        base: MODULE_WINDOW_BASE,
        size: PAGE_SIZE,
    }];
    assert_eq!(space.reserve(&modules, Some(0), 0), Err(Error::Pool));
    assert_eq!(space.phase(), Phase::Unreserved);
    assert_eq!(space.reserve(&[], None, 0), Err(Error::Window));
    assert_eq!(space.reserve(&modules, None, u64::MAX), Err(Error::Pool));
}
