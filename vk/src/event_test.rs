use super::{EventTable, SignalMode, WaitMode, satisfied};
use crate::completion::Effect;

#[test]
fn gequal_wait_uses_signed_wrap() {
    assert!(satisfied(WaitMode::GequalWrap, 0, 0xffff_fff0));
    assert!(!satisfied(WaitMode::GequalWrap, 1, 3));
    assert!(satisfied(WaitMode::Equal, 3, 3));
    assert!(!satisfied(WaitMode::Equal, 4, 3));
}

#[test]
fn gpu_release_keeps_the_cpu_epoch() {
    let mut events = EventTable::new();
    events.signal_cpu(1, SignalMode::Write, 1);
    events.apply(&Effect::Event {
        id: 1,
        mode: SignalMode::Add,
        value: 2,
        producer: 9,
    });
    let word = events.words[&1];
    assert_eq!(word.value, 3);
    assert_eq!(word.gpu_fence, 9);
    assert_eq!(word.cpu_epoch, 1);
    assert_eq!(events.epoch(), 1);
}
