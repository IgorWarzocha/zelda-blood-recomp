use super::support::{MIB, fixture, pattern};
use crate::{GuestAddr, MemoryState, ModuleImage, PAGE_SIZE, Permission};

#[test]
fn install_copies_the_image_and_seals_the_prefix() {
    let mut fix = fixture();
    let bytes = pattern((2 * PAGE_SIZE) as usize);
    let image = ModuleImage {
        name: "main",
        base: GuestAddr::new(fix.module),
        size: 2 * PAGE_SIZE,
        text_end: 0x100,
        data_off: PAGE_SIZE,
    };
    fix.space.install_image(image, &bytes).unwrap();
    let mut got = vec![0u8; bytes.len()];
    fix.space.read(image.base, &mut got).unwrap();
    assert_eq!(got, bytes);
    assert!(fix.space.write(image.base, &[1, 2, 3, 4]).is_err());
    let data = GuestAddr::new(fix.module + PAGE_SIZE);
    fix.space.write(data, &[9, 9, 9, 9]).unwrap();
    let text = fix.space.query(image.base).unwrap();
    assert_eq!(text.state, MemoryState::Code);
    assert_eq!(text.perm, Permission::ReadExecute);
    let data_info = fix.space.query(data).unwrap();
    assert_eq!(data_info.state, MemoryState::CodeData);
    assert_eq!(data_info.perm, Permission::ReadWrite);
}

#[test]
fn a_second_install_at_the_same_base_is_refused() {
    let mut fix = fixture();
    let bytes = vec![0u8; (2 * PAGE_SIZE) as usize];
    let image = ModuleImage {
        name: "main",
        base: GuestAddr::new(fix.module),
        size: 2 * PAGE_SIZE,
        text_end: 0x10,
        data_off: PAGE_SIZE,
    };
    fix.space.install_image(image, &bytes).unwrap();
    assert!(fix.space.install_image(image, &bytes).is_err());
}

#[test]
fn commit_stack_stays_inside_the_stack_region() {
    let mut fix = fixture();
    let top = fix.stack + 2 * MIB;
    let base = GuestAddr::new(top - PAGE_SIZE);
    fix.space.commit_stack(base, PAGE_SIZE).unwrap();
    fix.space.write(base, &[1]).unwrap();
    assert!(
        fix.space
            .commit_stack(GuestAddr::new(fix.heap), PAGE_SIZE)
            .is_err()
    );
}
