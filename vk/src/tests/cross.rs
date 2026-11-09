use super::{draw, draws, one};
use crate::Backend;

#[test]
fn a_channel_waiting_on_a_command_list_does_not_block_replay() {
    let mut backend = Backend::new();
    backend.gpu_scheduler().add(1);
    backend.gpu_scheduler().add(2);
    backend.gpu_scheduler().set_list(9, vec![1], true, 4);
    backend.gpu_scheduler().set_list(8, vec![2, 2], false, 0);
    backend.gpu_scheduler().push_entry(1, 9);
    backend.gpu_scheduler().push_entry(2, 8);
    backend.submit(one(3, vec![draw(5)])).unwrap();
    backend.pump().unwrap();
    assert!(backend.gpu_scheduler().parsed(1).is_empty());
    assert_eq!(backend.gpu_scheduler().parsed(2), &[vec![2, 2]]);
    assert_eq!(draws(&backend), vec![5]);
}
