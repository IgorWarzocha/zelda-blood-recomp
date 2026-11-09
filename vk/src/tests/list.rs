use super::{draw, draws, one, words};
use crate::{Backend, ReplayOp};

#[test]
fn one_queue_waiting_on_a_gpu_command_list_does_not_block_another() {
    let mut backend = Backend::new();
    backend.gpu_scheduler().set_list(9, vec![1, 2, 3], true, 5);
    backend
        .submit(one(1, vec![ReplayOp::GpuWritten(9)]))
        .unwrap();
    backend.submit(one(2, vec![draw(4)])).unwrap();
    backend.pump().unwrap();
    assert_eq!(draws(&backend), vec![4]);
    assert!(words(&backend).is_empty());
    assert_eq!(backend.gpu_scheduler().writer_waits(1), &[9]);
    assert_eq!(backend.gpu_scheduler().deferred(), 1);

    backend.gpu_scheduler().write_words(9, vec![8, 8]);
    backend.gpu_scheduler().submit_tick(5);
    backend.gpu_scheduler().complete_tick(5);
    backend.pump().unwrap();
    assert_eq!(words(&backend), vec![vec![8, 8]]);
    assert_eq!(backend.gpu_scheduler().writer_waits(1), &[9]);
}
