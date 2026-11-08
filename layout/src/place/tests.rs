use super::{place, LayoutEntry, LayoutError, PresentModule};
use crate::addr::{GuestAddr, ALIGN};
use crate::name::ModuleName;

fn module(name: ModuleName, size: u64) -> PresentModule {
    PresentModule { name, size }
}

fn entry(name: ModuleName, base: u64, size: u64) -> LayoutEntry {
    LayoutEntry {
        name,
        base: GuestAddr::new(base),
        size,
    }
}

#[test]
fn places_present_modules_in_load_order() {
    // Listed sdk-first. subsdk1..=subsdk9 are absent and must not consume a slot,
    // so sdk follows subsdk0 by one alignment, not by nine.
    let layout = place(&[
        module(ModuleName::Sdk, ALIGN + 1),
        module(ModuleName::Main, ALIGN),
        module(ModuleName::Subsdk0, 1),
    ])
    .unwrap();
    assert_eq!(
        layout.modules,
        vec![
            entry(ModuleName::Main, 0x70_0000_0000, ALIGN),
            entry(ModuleName::Subsdk0, 0x70_0020_0000, 1),
            entry(ModuleName::Sdk, 0x70_0040_0000, ALIGN + 1),
        ]
    );
}

#[test]
fn an_absent_main_stays_on_first_base() {
    let layout = place(&[module(ModuleName::Sdk, 0x1000)]).unwrap();
    assert_eq!(
        layout.modules,
        vec![entry(ModuleName::Sdk, 0x70_0000_0000, 0x1000)]
    );
}

#[test]
fn every_module_advances_one_alignment() {
    let present: Vec<_> = ModuleName::ORDER
        .into_iter()
        .map(|name| module(name, 1))
        .collect();
    let layout = place(&present).unwrap();
    assert_eq!(layout.modules.len(), ModuleName::ORDER.len());
    for (index, module) in layout.modules.iter().enumerate() {
        assert_eq!(module.name, ModuleName::ORDER[index]);
        assert_eq!(module.size, 1);
        assert_eq!(module.base.get(), 0x70_0000_0000 + (index as u64) * ALIGN);
    }
}

#[test]
fn a_zero_size_does_not_advance_the_cursor() {
    // layout.py sets the next base to align_up(base + size). Zero stays put.
    let layout = place(&[module(ModuleName::Main, 0), module(ModuleName::Sdk, 0x1000)]).unwrap();
    assert_eq!(
        layout.modules,
        vec![
            entry(ModuleName::Main, 0x70_0000_0000, 0),
            entry(ModuleName::Sdk, 0x70_0000_0000, 0x1000),
        ]
    );
}

#[test]
fn no_modules_place_nothing() {
    let present: &[PresentModule] = &[];
    assert!(place(present).unwrap().modules.is_empty());
}

#[test]
fn cursor_may_land_on_the_address_limit() {
    let size = (1 << 39) - 0x70_0000_0000;
    let layout = place(&[module(ModuleName::Main, size)]).unwrap();
    assert_eq!(
        layout.modules,
        vec![entry(ModuleName::Main, 0x70_0000_0000, size)]
    );
}

#[test]
fn cursor_past_the_address_limit_fails() {
    assert_eq!(
        place(&[module(ModuleName::Main, (1 << 39) - 0x70_0000_0000 + 1)]),
        Err(LayoutError::AboveAddressLimit {
            cursor: GuestAddr::new(0x80_0020_0000),
        })
    );
}

#[test]
fn a_later_module_can_pass_the_address_limit() {
    assert_eq!(
        place(&[
            module(ModuleName::Main, (1 << 39) - 0x70_0000_0000),
            module(ModuleName::Sdk, 1),
        ]),
        Err(LayoutError::AboveAddressLimit {
            cursor: GuestAddr::new(0x80_0020_0000),
        })
    );
}

#[test]
fn a_repeated_module_fails() {
    assert_eq!(
        place(&[
            module(ModuleName::Main, 1),
            module(ModuleName::Sdk, 1),
            module(ModuleName::Main, ALIGN),
        ]),
        Err(LayoutError::Duplicate(ModuleName::Main))
    );
}

#[test]
fn a_size_that_overflows_u64_fails() {
    assert_eq!(
        place(&[module(ModuleName::Main, u64::MAX)]),
        Err(LayoutError::Overflow)
    );
}

#[test]
fn alignment_that_overflows_u64_fails() {
    assert_eq!(
        place(&[module(ModuleName::Sdk, u64::MAX - 0x70_0000_0000)]),
        Err(LayoutError::Overflow)
    );
}
