//! Requalify the queue and publish its latest readiness under SDK ownership.
use super::super::GuestDevice;
use super::*;

pub(in crate::graphics::guest_commands) fn pump_one(
    guest: &mut GuestDevice,
    space: &SharedSpace,
    progress: &crate::graphics::Progress,
    address: u64,
) -> Result<Advance, BootFault> {
    let _fault_cut = guest.resources.native_fault_cut_window();
    let State {
        queues,
        pending,
        wake,
        render_demand,
        recording_pool,
        event_demands,
        ..
    } = &mut guest.commands;
    let queue = queues
        .get_mut(&address)
        .ok_or_else(|| fault(("invalid NVN queue", address)))?;
    // Only the current blocked operation can nominate a producer cut.
    event_demands.clear(queue.identity);
    let advance = Gpu {
        demand: render_demand,
        device: &mut guest.device,
        renderer: &mut guest.renderer,
        window: &mut guest.window,
        resources: &mut guest.resources,
        scene: &mut guest.scene,
        space,
        progress,
        wake,
        recording_pool: recording_pool.as_ref(),
        event_demands,
        accepted_submission: false,
    }
    .advance(queue)?;
    if matches!(&advance, Advance::Complete) {
        pending.remove(&address);
    }
    Ok(advance)
}
