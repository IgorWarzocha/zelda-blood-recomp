use super::{draw, draws, one, wait};
use crate::{Backend, Error, ReplayOp, ReplayPhase};

#[test]
fn a_later_submit_on_the_same_queue_waits_behind_its_head() {
    let mut backend = Backend::new();
    backend.submit(one(1, vec![wait(1, 1)])).unwrap();
    backend.submit(one(1, vec![draw(9)])).unwrap();
    backend.pump().unwrap();
    assert!(draws(&backend).is_empty());
    assert_eq!(backend.queue_phase(1), ReplayPhase::Stopped);
}

#[test]
fn call_and_jump_are_rejected_before_any_command_is_recorded() {
    let mut backend = Backend::new();
    backend
        .submit(one(1, vec![draw(1), ReplayOp::Call]))
        .unwrap();
    assert_eq!(backend.pump(), Err(Error::NotFlat));
    assert!(draws(&backend).is_empty());
}

#[test]
fn a_queue_cannot_wait_on_its_own_ticket() {
    let mut backend = Backend::new();
    let mut submission = one(1, vec![draw(1)]);
    submission.waits.push(crate::GuestTicket::new(1));
    assert_eq!(backend.submit(submission), Err(Error::Dependency));
}
