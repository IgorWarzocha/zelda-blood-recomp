//! Bounded metadata joins for the exact native programs receiving GPU stamps.
use crate::{Program, commands::Op};

pub(super) const LIMIT: usize = 8192;

pub(super) fn capture(lists: &[Program], remaining: &mut usize) -> Vec<String> {
    let mut rows = Vec::new();
    for (slot, program) in lists.iter().enumerate() {
        for (op, command) in program.0.ops().enumerate() {
            let Op::Launch(launch) = command else {
                continue;
            };
            if *remaining == 0 {
                return rows;
            }
            *remaining -= 1;
            rows.push(format!(
                "slot={slot} op={op} kind={} {}",
                launch.kind(),
                launch.diagnostic()
            ));
        }
    }
    rows
}
