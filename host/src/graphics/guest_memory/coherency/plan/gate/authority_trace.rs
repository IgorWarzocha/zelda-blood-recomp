//! Candidate-only evidence. No source stamp or byte is admitted by this probe.
use super::*;
use std::sync::{
    OnceLock,
    atomic::{AtomicUsize, Ordering},
};

const EVENT: &str = "nvn_predicate_first_authority";
const ATTEMPTS: usize = 128;
const FRAGMENTS: usize = 32;
const STAMP_BYTES: u64 = 64 * 1024;

pub(super) fn begin() -> Option<usize> {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    if !*ENABLED
        .get_or_init(|| std::env::var("ZELDA_PREDICATE_FIRST_AUTHORITY").as_deref() == Ok("1"))
        || !platform::frame_trace::event_enabled(EVENT)
    {
        return None;
    }
    NEXT.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
        (n < ATTEMPTS).then_some(n + 1)
    })
    .ok()
}

pub(super) fn rejected(
    resources: &Resources,
    space: &SharedSpace,
    preparation: &IssuePreparation,
    input: &OperationInput,
    program: &nvn::Program,
    attempt: usize,
) {
    let key = program.lifetime_key().0;
    let Ok(mut memory) = locked_space(space) else {
        unavailable(key, attempt, "space-lock");
        return;
    };
    let Ok(state) = resources.coherence.authority.lock() else {
        unavailable(key, attempt, "authority-lock");
        return;
    };
    let mut parts = Vec::new();
    let mut truncated = false;
    'writes: for write in &input.plan.writes {
        let owner = Backing(write.pool.clone());
        if state.raw.covers(&write.range, &owner) {
            continue;
        }
        for (range, foreign) in missing(&state.raw, write.range.clone(), &owner) {
            if parts.len() == FRAGMENTS {
                truncated = true;
                break 'writes;
            }
            let guard = if state.guards.overlaps(range.clone()).next().is_none() {
                "unarmed"
            } else if state.guards.gaps(range.clone()).is_empty() {
                "guarded"
            } else {
                "partial"
            };
            // The input's committed and pending converted-image plane checks
            // succeeded before the raw-coverage guard. A blocked prefix here
            // therefore identifies an earlier raw write at the logical range.
            let holes = preparation.inputs.gaps(range.clone());
            let prefix = if holes.is_empty() {
                "raw"
            } else if holes.as_slice() == [range.clone()] {
                "clear"
            } else {
                "partial-raw"
            };
            parts.push((write, range, foreign, guard, prefix));
        }
    }
    drop(state);

    let mut observation = memory.cpu_write_observation();
    for (part, (write, range, foreign, guard, prefix)) in parts.iter().enumerate() {
        let (lo, hi) = (range.start, range.end);
        let bytes = hi - lo;
        let addr = GuestAddr::new(lo);
        let pool = &write.pool;
        let logical = pool
            .cpu()
            .filter(|&base| base == pool.address && base <= lo);
        let physical = logical.and_then(|_| pool.cpu_slice(lo, bytes).ok());
        let raw = physical.as_ref().map(nvn::PhysicalSlice::address);
        let alias = match raw {
            Some(raw)
                if resources.aliases.gated_preservation_has_image(
                    preparation.aliases.as_ref(),
                    raw..raw + bytes,
                ) =>
            {
                "image"
            }
            Some(_) => "no-image",
            None => "unresolved",
        };
        let existing_seed = raw.is_some_and(|raw| {
            input.seeds().iter().any(|seed| {
                seed.range.start <= raw
                    && raw + bytes <= seed.range.end
                    && seed.start + (raw - seed.range.start) == lo
            })
        });
        let stamp = if foreign.is_some() || *prefix != "clear" || alias != "no-image" {
            "not-canonical"
        } else if bytes > STAMP_BYTES {
            "budget"
        } else {
            match memory.cpu_source_stamp_observed(addr, bytes, &mut observation) {
                Ok(Some(_)) => "eligible",
                Ok(None) => "unavailable",
                Err(_) => "error",
            }
        };
        platform::frame_trace::event(
            EVENT,
            format_args!(
                "attempt={attempt} source={key} part={part} write={:#x}..{:#x} missing={lo:#x}..{hi:#x} bytes={bytes} pool={} pool_base={:#x} pool_flags={:#x} physical={raw:#x?} foreign_pool={foreign:?} guard={guard} prefix={prefix} alias={alias} readable={} writable={} stamp={stamp} existing_seed={existing_seed}",
                write.range.start,
                write.range.end,
                pool.serial,
                pool.address,
                pool.flags,
                memory.readable(addr, bytes),
                memory.writable(addr, bytes),
            ),
        );
    }
    platform::frame_trace::event(
        EVENT,
        format_args!(
            "attempt={attempt} source={key} writes={} fragments={} truncated={truncated} last_attempt={}",
            input.plan.writes.len(),
            parts.len(),
            attempt + 1 == ATTEMPTS,
        ),
    );
}

fn unavailable(key: u64, attempt: usize, reason: &str) {
    platform::frame_trace::event(
        EVENT,
        format_args!("attempt={attempt} source={key} unavailable={reason}"),
    );
}

// Partition missing same-backing coverage into true canonical holes and
// overlaps with other committed raw owners. All intervals remain clipped.
fn missing<'a>(
    raw: &'a residency::Intervals<Backing>,
    range: Range<u64>,
    owner: &'a Backing,
) -> impl Iterator<Item = (Range<u64>, Option<u64>)> + 'a {
    let mut cursor = range.start;
    let end = range.end;
    raw.overlaps(range)
        .map(Some)
        .chain(std::iter::once(None))
        .flat_map(move |next| {
            let start = next.as_ref().map_or(end, |(part, _)| part.start);
            let gap = (cursor < start).then_some((cursor..start, None));
            let foreign = next.and_then(|(part, backing)| {
                cursor = part.end;
                (backing != owner).then_some((part, Some(backing.0.serial)))
            });
            gap.into_iter().chain(foreign)
        })
}
