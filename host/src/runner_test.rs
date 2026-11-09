//! Regression for architectural LR, not an alternative call-stack model.

use crate::{enter, entry_test, fault::BootFault, lifted, plan::Plan, schedule};

#[test]
fn bl_publishes_lr_and_ret_uses_the_guest_restored_value() {
    let _hold = entry_test::lock();
    let (space, _) = entry_test::reserved_code(&[
        0xaa1e03f3, // mov x19, x30: preserve the outer link
        0x94000004, // bl +16
        0xaa1303fe, // mov x30, x19: restore the outer link
        0xd65f03c0, // ret
        0xd4200000, // brk: a wrong return must not be treated as success
        0xaa1e03e0, // mov x0, x30: observe BL's architectural link
        0xd65f03c0, // ret
    ]);
    let base = memory::MODULE_WINDOW_BASE.get();
    let mut scheduled = schedule::schedule(&space).unwrap();
    let plan = Plan {
        start: base,
        nnmain: base + 0x800,
        modules: Vec::new(),
    };
    let outcome = enter::enter(
        &space,
        &mut scheduled,
        plan,
        &[(base, lifted::enter as cpu::GuestFn)],
    )
    .unwrap();
    assert_eq!(outcome.fault, BootFault::StartReturned);
    assert_eq!(scheduled.cpu.x[0], base + 8);
    assert!(!outcome.nnmain_entered);
}
