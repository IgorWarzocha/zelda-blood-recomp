//! Aggregate changed token classes on a physically retired tape's exact rows.
use super::{DrawKind, Shape};
use native_vk::graphics::{OrdinalClass, OrdinalOperand};
use std::fmt;

pub(crate) const EVENT: &str = "nvn_tape_token_changes";

#[derive(Default)]
pub(crate) struct Changes {
    // Mode, exact class mask, (rows, contiguous runs in tape draw order).
    bins: [[[u64; 2]; 32]; 2],
    last: Option<(usize, usize)>,
    ordinal: [[u64; OrdinalClass::COUNT]; 2],
}

impl Changes {
    pub(super) fn row<'a>(
        &mut self,
        shape: &Shape,
        explicit: bool,
        delta: Option<(&[u8], &[u8])>,
        ordinal: impl FnOnce() -> &'a [OrdinalOperand],
    ) {
        let mode = usize::from(explicit);
        let mask = delta.map_or(0, |(old, new)| {
            let push = shape.push_bytes as usize;
            let roots = push.min(64);
            let vertices = push + shape.vertex_bindings.len() * 16;
            let index = vertices + 16 * usize::from(shape.kind == DrawKind::Indexed);
            let heap_changed = old[roots..push] != new[roots..push];
            if heap_changed {
                for ((old, new), class) in old[roots..push]
                    .chunks_exact(8)
                    .zip(new[roots..push].chunks_exact(8))
                    .zip(ordinal())
                {
                    if old != new {
                        self.ordinal[mode][class.class as usize] += 1;
                    }
                }
            }
            usize::from(old[..roots] != new[..roots])
                | usize::from(heap_changed) << 1
                | usize::from(old[push..vertices] != new[push..vertices]) << 2
                | usize::from(old[vertices..index] != new[vertices..index]) << 3
                | usize::from(old[index..] != new[index..]) << 4
        });
        let bin = &mut self.bins[mode][mask];
        bin[0] += 1;
        let current = Some((mode, mask));
        bin[1] += u64::from(self.last != current);
        self.last = current;
    }

    pub(crate) fn merge(&mut self, tape: &Self) {
        for (out, tape) in self
            .bins
            .iter_mut()
            .flatten()
            .zip(tape.bins.iter().flatten())
        {
            out[0] += tape[0];
            out[1] += tape[1];
        }
        for (out, count) in self
            .ordinal
            .iter_mut()
            .flatten()
            .zip(tape.ordinal.iter().flatten())
        {
            *out += count;
        }
    }

    pub(crate) fn report(&self, batch: u64, companion_draws: u64) {
        for (mode, bins) in self.bins.iter().enumerate() {
            if bins.iter().all(|bin| bin[0] == 0) {
                continue;
            }
            let masks = fmt::from_fn(|f| {
                let mut sep = "";
                for (mask, &[rows, runs]) in bins.iter().enumerate().filter(|(_, bin)| bin[0] != 0)
                {
                    write!(f, "{sep}{mask}:{rows}:{runs}")?;
                    sep = ",";
                }
                Ok(())
            });
            let tables = fmt::from_fn(|f| {
                let mut sep = "";
                for (class, count) in OrdinalClass::LABELS
                    .into_iter()
                    .zip(self.ordinal[mode])
                    .filter(|(_, n)| *n != 0)
                {
                    write!(f, "{sep}{class}:{count}")?;
                    sep = ",";
                }
                Ok(())
            });
            platform::frame_trace::event(
                EVENT,
                format_args!(
                    "batch={batch} mode={} companion_draws={companion_draws} mask_rows_runs={masks} changed_tables={tables}",
                    ["implicit", "explicit"][mode],
                ),
            );
        }
    }
}
