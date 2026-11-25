//! Publication evidence comes from actual field writes, without another row.
use super::Field;

pub(crate) const EVENT: &str = "nvn_tape_fragment_changes";

#[derive(Default)]
pub(crate) struct Changes([[u64; 6]; 2]);

impl Changes {
    pub(super) fn row(&mut self, explicit: bool) {
        self.0[usize::from(explicit)][0] += 1;
    }

    pub(super) fn written(&mut self, explicit: bool, field: Field, bytes: usize) {
        self.0[usize::from(explicit)][field as usize + 1] += bytes as u64;
    }

    pub(crate) fn merge(&mut self, tape: &Self) {
        for (out, value) in self.0.iter_mut().flatten().zip(tape.0.iter().flatten()) {
            *out += value;
        }
    }

    pub(crate) fn report(&self, batch: u64, companion_draws: u64) {
        for (mode, &[rows, roots, heap, vertex, index, arguments]) in self.0.iter().enumerate() {
            if rows == 0 {
                continue;
            }
            platform::frame_trace::event(
                EVENT,
                format_args!(
                    "batch={batch} mode={} rows={rows} companion_draws={companion_draws} root_bytes={roots} heap_bytes={heap} vertex_bytes={vertex} index_bytes={index} argument_bytes={arguments}",
                    ["implicit", "explicit"][mode],
                ),
            );
        }
    }
}
