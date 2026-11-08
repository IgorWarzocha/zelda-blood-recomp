use super::Scheduler;

#[test]
fn one_waiting_channel_does_not_block_the_other() {
    let mut sched = Scheduler::new();
    sched.add(1);
    sched.add(2);
    sched.set_list(9, vec![1, 1, 1], true, 5);
    sched.set_list(8, vec![4, 5], false, 0);
    sched.push_entry(1, 9);
    sched.push_entry(2, 8);
    assert_eq!(sched.pump(), vec![2]);
    assert!(sched.parsed(1).is_empty());
    assert_eq!(sched.parsed(2), &[vec![4, 5]]);
    assert_eq!(sched.writer_waits(1), &[9]);
    assert_eq!(sched.deferred(), 1);

    sched.write_words(9, vec![8, 8, 8]);
    sched.submit_tick(5);
    sched.complete_tick(5);
    sched.pump();
    assert_eq!(sched.parsed(1), &[vec![8, 8, 8]]);
    assert_eq!(sched.writer_waits(1), &[9]);
}

#[test]
fn an_early_return_does_not_skip_the_next_writer_wait() {
    let mut sched = Scheduler::new();
    sched.add(1);
    sched.set_list(3, vec![1], true, 5);
    sched.push_entry(1, 3);
    sched.submit_tick(5);
    sched.step(1);
    assert_eq!(sched.writer_waits(1), &[3]);
    assert!(sched.parsed(1).is_empty());

    sched.complete_tick(5);
    sched.set_acquire_waiting(1, true);
    sched.step(1);
    assert!(sched.parsed(1).is_empty());
    assert_eq!(sched.writer_waits(1), &[3]);

    sched.set_acquire_waiting(1, false);
    sched.step(1);
    assert_eq!(sched.writer_waits(1), &[3, 3]);
    assert_eq!(sched.parsed(1), &[vec![1]]);
}
