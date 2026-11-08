use crate::id::{CoreId, CreateCore, Priority, CORE_COUNT, CORE_MASK, PRIORITY_MASK, PRIORITY_MAX, PRIORITY_MIN};

#[test]
fn priority_mask_matches_the_accepted_range() {
    let mut mask = 0u64;
    for bit in PRIORITY_MIN..=PRIORITY_MAX {
        mask |= 1u64 << bit;
    }
    assert_eq!(mask, PRIORITY_MASK);
}

#[test]
fn core_mask_covers_every_virtual_core() {
    assert_eq!(CORE_MASK, (1u64 << CORE_COUNT) - 1);
    assert_eq!(CoreId::new(5).unwrap().index(), 5);
    assert!(CoreId::new(6).is_none());
}

#[test]
fn create_thread_core_argument() {
    assert!(CreateCore::from_create_arg(-4).is_none());
    assert!(CreateCore::from_create_arg(3).is_none());
    let negative = CreateCore::from_create_arg(-1).unwrap();
    assert_eq!(negative.initial_ideal(), CoreId::MAIN);
    assert_eq!(negative.initial_affinity().bits(), 0b111);
    let ideal = CreateCore::from_create_arg(2).unwrap();
    assert_eq!(ideal.initial_ideal().index(), 2);
    assert!(ideal.initial_affinity().allows(CoreId::new(2).unwrap()));
    assert!(!ideal.initial_affinity().allows(CoreId::MAIN));
}

#[test]
fn priority_bounds() {
    assert!(Priority::new(27).is_none());
    assert_eq!(Priority::new(28).unwrap().raw(), 28);
    assert_eq!(Priority::MAIN.raw(), 44);
    assert!(Priority::new(59).is_some());
    assert!(Priority::new(60).is_none());
}
