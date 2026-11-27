//! Explain the existing decline without recording or granting a producer point.
use super::{PhysicalSlice, Placement, PointSupport, Ranges, extent};
use crate::surface::PendingSeed;

pub(super) const EVENT: &str = "nvn_host_point_candidate";
const MAX_RANGES: usize = 8;

pub(super) fn declined(tail: u64, plan: &Placement<'_>, raw: &[PhysicalSlice]) {
    let mut scenes = 0;
    let mut live = [0; 2];
    let mut stale = 0;
    let mut opaque = 0;
    for (encoding, effects) in plan.encodings.iter().zip(plan.effects) {
        scenes += usize::from(encoding.has_scene());
        opaque += usize::from(effects.support == PointSupport::Opaque);
        for surface in &encoding.seed_images {
            match surface.pending_seed() {
                Some(PendingSeed::Initial) => live[0] += 1,
                Some(PendingSeed::Transfer(_)) => live[1] += 1,
                None => stale += 1,
            }
        }
    }
    platform::frame_trace::event(
        EVENT,
        format_args!(
            "phase=encoding batch_hint={tail} programs={} scenes={scenes} opaque={opaque} live_initial={} live_transfer={} stale_seeds={stale} ranges={} sampled={}",
            plan.encodings.len(),
            live[0],
            live[1],
            raw.len(),
            raw.len().min(MAX_RANGES)
        ),
    );
    let samples = &raw[..raw.len().min(MAX_RANGES)];
    let mut missing = Ranges::default();
    for slice in samples {
        let (start, end) = extent(slice);
        missing.insert(start, end);
    }
    plan.subtract_writes(&mut missing);
    for (ordinal, slice) in samples.iter().enumerate() {
        let start = slice.address();
        let bytes = slice.size();
        let end = start + bytes;
        let origin = slice
            .span
            .buffer
            .guest_origin
            .get()
            .and_then(|owner| owner.cpu_alias(start, bytes));
        let last_writer = plan
            .effects
            .iter()
            .rposition(|e| e.writes.overlaps(start, end));
        let covered = !missing.overlaps(start, end);
        let (touch, command) = plan.locate(slice).map_or((None, None), |(last, endpoint)| {
            let command = endpoint
                .filter(|point| !point.needs_coverage || covered)
                .map(|point| point.command);
            (Some(last), command)
        });
        let scene_before = touch.is_some_and(|last| {
            plan.encodings[..last]
                .iter()
                .any(|encoding| encoding.has_scene())
        });
        let scene_at = touch.is_some_and(|last| plan.encodings[last].has_scene());
        let scene_after = touch.is_some_and(|last| {
            plan.encodings[last + 1..]
                .iter()
                .any(|encoding| encoding.has_scene())
        });
        let touch_commands = touch.map(|last| plan.encodings[last].command_count());
        platform::frame_trace::event(
            EVENT,
            format_args!(
                "phase=range batch_hint={tail} ordinal={ordinal} raw={start:#x} bytes={bytes} pool_cpu={origin:?} writer={:?} last_touch={:?} covered={} cut_command={command:?} last_program_commands={touch_commands:?} scene_before={scene_before} scene_at={scene_at} scene_after={scene_after}",
                last_writer.map(|at| at + 1),
                touch.map(|at| at + 1),
                covered
            ),
        );
    }
}
