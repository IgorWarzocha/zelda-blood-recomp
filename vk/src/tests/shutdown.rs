use super::{one, signal};
use crate::{Backend, Error, ShutdownStep};

#[test]
fn shutdown_order_is_replay_presents_completion_thread_memory_device() {
    let mut backend = Backend::new();
    backend.submit(one(1, vec![signal(4, 1)])).unwrap();
    backend.pump().unwrap();
    assert_eq!(backend.event_value(4), 0);
    backend.shutdown().unwrap();
    assert_eq!(
        backend.shutdown_log(),
        &[
            ShutdownStep::ReplayDrain,
            ShutdownStep::Presents,
            ShutdownStep::Completion,
            ShutdownStep::ReplayThread,
            ShutdownStep::Memory,
            ShutdownStep::Device,
        ]
    );
    assert_eq!(backend.event_value(4), 1);
    backend.shutdown().unwrap();
    assert_eq!(backend.shutdown_log().len(), 6);
    assert_eq!(backend.pump(), Err(Error::ShutDown));
}

#[test]
fn shutdown_does_not_start_while_a_queue_is_stopped() {
    let mut backend = Backend::new();
    backend.submit(one(1, vec![super::wait(1, 1)])).unwrap();
    assert_eq!(backend.shutdown(), Err(Error::Blocked));
    assert!(backend.shutdown_log().is_empty());
}
