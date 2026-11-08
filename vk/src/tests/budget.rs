use super::{draw, one, wait};
use crate::{Backend, Error, UNIFORM_BUDGET};

#[test]
fn uniform_budget_blocks_until_replay_is_stalled_or_the_bytes_retire() {
    let mut backend = Backend::new();
    let mut first = one(1, vec![wait(1, 1)]);
    first.uniform_bytes = UNIFORM_BUDGET;
    backend.submit(first).unwrap();
    let mut second = one(2, vec![draw(1)]);
    second.uniform_bytes = 1;
    assert_eq!(backend.submit(second), Err(Error::UniformBudget));
    backend.pump().unwrap();
    assert!(backend.stalled());
    let mut third = one(2, vec![draw(1)]);
    third.uniform_bytes = 1;
    assert!(backend.submit(third).is_ok());
}

#[test]
fn a_second_present_waits_unless_every_head_is_stopped() {
    let mut backend = Backend::new();
    backend.present(1).unwrap();
    assert_eq!(backend.present(1), Err(Error::FrameBound));
    backend.pump().unwrap();
    assert!(backend.present(2).is_ok());

    let mut stalled = Backend::new();
    stalled.submit(one(1, vec![wait(1, 1)])).unwrap();
    stalled.present(1).unwrap();
    stalled.pump().unwrap();
    assert!(stalled.stalled());
    assert!(stalled.present(2).is_ok());
}
