use crate::thread::{SchedState, ThreadPrefix};

#[test]
fn sched_state_names_match_the_trace_table() {
    assert_eq!(SchedState::Off.name(), "off");
    assert_eq!(SchedState::Address.name(), "addr");
    assert_eq!(SchedState::Condvar.name(), "cv");
}

#[test]
fn thread_prefix_leads_with_the_host_words() {
    assert_eq!(std::mem::size_of::<ThreadPrefix>(), 8);
    assert_eq!(std::mem::offset_of!(ThreadPrefix, host_depth), 4);
}
