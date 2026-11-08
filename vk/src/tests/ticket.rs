use super::{draw, one, wait, draws};
use crate::{Backend, GuestTicket};

#[test]
fn a_higher_ticket_completes_while_an_older_queue_is_stopped() {
    let mut backend = Backend::new();
    let older = backend.submit(one(1, vec![wait(1, 1)])).unwrap();
    let newer = backend.submit(one(2, vec![draw(7)])).unwrap();
    backend.pump().unwrap();
    assert_eq!(draws(&backend), vec![7]);
    assert!(backend.physical_of(older).is_none());
    let physical = backend.physical_of(newer).unwrap();
    assert!(!backend.fence_wait(newer));
    assert_eq!(backend.fence_done(), GuestTicket::new(0));
    assert_eq!(backend.replayed_submits(), 0);
    assert_eq!(backend.contiguous_done(), 0);
    backend.complete_to(physical);
    assert!(backend.fence_wait(newer));
    assert!(!backend.fence_wait(older));
    assert_eq!(backend.fence_done(), GuestTicket::new(0));
    assert_eq!(backend.queue_phase(1), crate::ReplayPhase::Stopped);
    assert_eq!(backend.queue_phase(2), crate::ReplayPhase::Idle);
}

#[test]
fn a_release_behind_a_stopped_queue_does_not_block_another_queue() {
    let mut backend = Backend::new();
    backend.submit(one(1, vec![wait(1, 1)])).unwrap();
    backend.release(4).unwrap();
    backend.write_back(8).unwrap();
    backend.submit(one(2, vec![draw(3)])).unwrap();
    backend.pump().unwrap();
    assert_eq!(draws(&backend), vec![3]);
    assert_eq!(backend.releases_done(), 0);
    assert_eq!(backend.loose_labels(), vec![4, 8]);
}

#[test]
fn an_empty_submit_still_publishes_a_physical_fence() {
    let mut backend = Backend::new();
    let ticket = backend.submit(one(1, Vec::new())).unwrap();
    backend.pump().unwrap();
    let physical = backend.physical_of(ticket).unwrap();
    assert!(!backend.fence_wait(ticket));
    backend.complete_to(physical);
    assert!(backend.fence_wait(ticket));
    assert_eq!(backend.fence_done(), ticket);
}
