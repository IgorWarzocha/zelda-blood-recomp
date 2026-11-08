use crate::thread::ThreadPrefix;

#[test]
fn thread_prefix_leads_with_the_host_words() {
    assert_eq!(std::mem::size_of::<ThreadPrefix>(), 8);
    assert_eq!(std::mem::offset_of!(ThreadPrefix, host_depth), 4);
}
