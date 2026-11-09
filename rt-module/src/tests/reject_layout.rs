use super::{Scratch, entry};
use crate::{ADDRESS_LIMIT, BASE_ALIGN, FIRST_BASE, LoadError, ModuleName, RelocationBindings};

fn load(layout: &[crate::LayoutEntry]) -> Result<Vec<crate::LoadedModule>, LoadError> {
    let scratch = Scratch::new("layout");
    crate::load(scratch.path(), layout, RelocationBindings::NONE)
}

#[test]
fn an_empty_layout_is_rejected() {
    assert!(matches!(load(&[]), Err(LoadError::EmptyLayout)));
}

#[test]
fn modules_must_follow_load_order() {
    let layout = [
        entry(ModuleName::Sdk, FIRST_BASE.get(), 0x2000),
        entry(ModuleName::Main, FIRST_BASE.get() + BASE_ALIGN, 0x2000),
    ];
    assert!(matches!(
        load(&layout),
        Err(LoadError::OutOfOrder {
            name: ModuleName::Main
        })
    ));
}

#[test]
fn a_repeated_module_is_rejected() {
    let layout = [
        entry(ModuleName::Main, FIRST_BASE.get(), 0x2000),
        entry(ModuleName::Main, FIRST_BASE.get() + BASE_ALIGN, 0x2000),
    ];
    assert!(matches!(
        load(&layout),
        Err(LoadError::Duplicate {
            name: ModuleName::Main
        })
    ));
}

#[test]
fn bases_are_aligned_and_images_are_non_empty() {
    let unaligned = [entry(ModuleName::Main, FIRST_BASE.get() + 0x1000, 0x2000)];
    assert!(matches!(
        load(&unaligned),
        Err(LoadError::UnalignedBase {
            name: ModuleName::Main
        })
    ));
    let empty = [entry(ModuleName::Main, FIRST_BASE.get(), 0)];
    assert!(matches!(
        load(&empty),
        Err(LoadError::ZeroSize {
            name: ModuleName::Main
        })
    ));
}

#[test]
fn the_exclusive_end_must_stay_within_the_address_limit() {
    let base = ADDRESS_LIMIT - BASE_ALIGN;
    let layout = [entry(ModuleName::Main, base, BASE_ALIGN + 0x1000)];
    assert!(matches!(
        load(&layout),
        Err(LoadError::AddressLimit {
            name: ModuleName::Main
        })
    ));
}

#[test]
fn overlapping_modules_are_rejected() {
    let layout = [
        entry(ModuleName::Main, FIRST_BASE.get(), 0x2000),
        entry(ModuleName::Subsdk0, FIRST_BASE.get(), 0x2000),
    ];
    assert!(matches!(
        load(&layout),
        Err(LoadError::Overlap {
            name: ModuleName::Subsdk0
        })
    ));
}
