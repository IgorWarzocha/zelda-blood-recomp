use super::{draw, one, signal, wait, draws};
use crate::{Backend, SignalMode};

#[test]
fn a_wait_records_only_after_the_signal_callback() {
    let mut backend = Backend::new();
    let producer = backend.submit(one(1, vec![draw(1), signal(4, 1)])).unwrap();
    let mut consumer = one(2, vec![wait(4, 1), draw(2)]);
    consumer.has_uniforms = true;
    let consumer = backend.submit(consumer).unwrap();
    backend.pump().unwrap();
    assert_eq!(draws(&backend), vec![1]);
    assert_eq!(backend.event_value(4), 0);
    let physical = backend.physical_of(producer).unwrap();
    backend.complete_to(physical);
    assert_eq!(backend.event_value(4), 1);
    assert!(backend.fence_wait(producer));
    assert!(!backend.fence_wait(consumer));
    assert_eq!(backend.resume_captures(), 0);
    backend.pump().unwrap();
    assert_eq!(draws(&backend), vec![1, 2]);
    let consumer_fence = backend.physical_of(consumer).unwrap();
    assert_ne!(consumer_fence, physical);
    assert!(!backend.fence_wait(consumer));
    backend.complete_to(consumer_fence);
    assert!(backend.fence_wait(consumer));
    assert_eq!(backend.fence_done(), consumer);
}

#[test]
fn a_cpu_release_refreshes_uniforms_and_a_gpu_release_does_not() {
    let mut backend = Backend::new();
    backend.signal_cpu(4, SignalMode::Write, 1);
    let mut consumer = one(2, vec![wait(4, 1), draw(3)]);
    consumer.has_uniforms = true;
    backend.submit(consumer).unwrap();
    backend.pump().unwrap();
    assert_eq!(draws(&backend), vec![3]);
    assert_eq!(backend.resume_captures(), 1);
}
