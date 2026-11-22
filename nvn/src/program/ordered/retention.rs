//! Bound cached physical encodings while admitted users keep their own leases.
use crate::Program;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

const PROGRAMS: u64 = 16384;
const COMMANDS: u64 = 262144;
static RETAINED: AtomicU64 = AtomicU64::new(0);
static REFUSALS: AtomicU64 = AtomicU64::new(0);

pub(super) struct Retention(u64);

impl Retention {
    pub(super) fn take(program: &Program) -> Option<Self> {
        // Physical recordings and query scratch retain real storage, separate
        // from a logical owner's recent selection count. These are cache
        // bounds; an uncached valid program still executes normally.
        let commands = program.native_commands().max(1) as u64;
        if commands > COMMANDS {
            Self::refused(RETAINED.load(Relaxed), commands, "program-size");
            return None;
        }
        let charge = (1u64 << 32) | commands;
        match RETAINED.fetch_update(Relaxed, Relaxed, |used| {
            ((used >> 32) < PROGRAMS && (used & u32::MAX as u64) + commands <= COMMANDS)
                .then_some(used + charge)
        }) {
            Ok(previous) => {
                let used = previous + charge;
                if (used >> 32).is_multiple_of(256) {
                    Self::sample(used, commands, REFUSALS.load(Relaxed), "retained");
                }
                Some(Self(charge))
            }
            Err(used) => {
                Self::refused(used, commands, "capacity");
                None
            }
        }
    }

    fn refused(used: u64, commands: u64, cause: &'static str) {
        let refusals = REFUSALS.fetch_add(1, Relaxed) + 1;
        if refusals == 1 || refusals.is_multiple_of(256) {
            Self::sample(used, commands, refusals, cause);
        }
    }

    fn sample(used: u64, commands: u64, refusals: u64, cause: &'static str) {
        platform::frame_trace::event(
            "nvn_ordered_retention",
            format_args!(
                "cause={cause} programs={} commands={} requested_commands={commands} refusals={refusals} max_programs={PROGRAMS} max_commands={COMMANDS}",
                used >> 32,
                used & u32::MAX as u64,
            ),
        );
    }
}

impl Drop for Retention {
    fn drop(&mut self) {
        RETAINED.fetch_sub(self.0, Relaxed);
    }
}
