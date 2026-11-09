use super::support::{MIB, fixture, pattern};
use crate::{GuestAddr, MemoryAttr, MemoryState, PAGE_SIZE, Permission, SvcResult, info_id};

#[test]
fn map_read_and_write_use_the_host_address() {
    let mut fix = fixture();
    let heap = GuestAddr::new(fix.heap);
    let stack = GuestAddr::new(fix.stack);
    fix.space.set_heap_size(4 * MIB).unwrap();
    let bytes = pattern(PAGE_SIZE as usize);
    fix.space.write(heap, &bytes).unwrap();

    // Readable module data is not a movable heap/alias allocation.
    let image = crate::ModuleImage {
        name: "main",
        base: GuestAddr::new(fix.module),
        size: 2 * PAGE_SIZE,
        text_end: 0x100,
        data_off: PAGE_SIZE,
    };
    fix.space
        .install_image(image, &vec![0; (2 * PAGE_SIZE) as usize])
        .unwrap();
    assert_eq!(
        fix.space
            .map(stack, GuestAddr::new(fix.module + PAGE_SIZE), PAGE_SIZE)
            .unwrap(),
        SvcResult::INVALID_REGION
    );
    assert_eq!(fix.space.query(stack).unwrap().state, MemoryState::Free);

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
