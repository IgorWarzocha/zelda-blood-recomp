use super::{Effect, Timeline};

#[test]
fn callbacks_run_in_add_order_before_done_advances() {
    let mut timeline = Timeline::new();
    let first = timeline.reserve();
    timeline.publish(first);
    let second = timeline.reserve();
    timeline.publish(second);
    assert!(timeline.push(first, Effect::Marker(1)).is_empty());
    assert!(timeline.push(first, Effect::Marker(2)).is_empty());
    assert!(timeline.push(second, Effect::Marker(3)).is_empty());
    assert!(!timeline.is_signaled(second));
    let ran = timeline.reach(second);
    assert_eq!(
        ran,
        vec![Effect::Marker(1), Effect::Marker(2), Effect::Marker(3)]
    );
    assert!(timeline.log().iter().all(|ran| ran.done_before == 0));
    assert_eq!(timeline.done(), second);
    assert!(timeline.is_signaled(second));
    assert!(!timeline.is_signaled(second + 1));
    assert_eq!(timeline.woke(), 1);
    assert!(timeline.reach(second).is_empty());
    assert_eq!(timeline.woke(), 1);
}

#[test]
fn an_earlier_fence_does_not_pass_the_head() {
    let mut timeline = Timeline::new();
    let issued = timeline.reserve();
    timeline.publish(issued);
    timeline.reach(issued);
    assert!(timeline.push(10, Effect::Marker(10)).is_empty());
    assert!(timeline.push(1, Effect::Marker(1)).is_empty());
    assert!(timeline.log().is_empty());
    assert_eq!(timeline.pending(), 2);
}

#[test]
fn finish_drops_callbacks_that_were_never_issued() {
    let mut timeline = Timeline::new();
    assert!(timeline.push(100, Effect::Marker(100)).is_empty());
    let ran = timeline.finish();
    assert!(ran.is_empty());
    assert!(timeline.is_stopped());
    assert_eq!(timeline.pending(), 0);
    assert_eq!(timeline.done(), 0);
}
