//! Equal sealed source occurrences with no live replacements lend the
//! already-recorded tape and operands. The idle index retains no Source.
use super::*;
use ash::vk::Handle;

pub(super) type Key = Arc<[u64]>;

pub(super) fn key<'a>(streams: impl Iterator<Item = Stream<'a>>) -> Option<Vec<u64>> {
    streams
        .map(|stream| {
            (stream.bridges.is_empty()
                && stream.launches.is_empty()
                && stream.gate.is_none()
                && stream.report_cuts.is_empty())
            .then_some(stream.source.identity)
        })
        .collect()
}

impl Idle {
    pub(super) fn take_exact(&mut self, key: &[u64], engine: &Arc<Engine>) -> Option<Template> {
        let (_, _, hash, command) = *self.exact.get(key)?;
        let rows = self.rows.get_mut(&hash)?;
        let at = rows.iter().position(|row| {
            row.command.buffer().as_raw() == command
                && row
                    ._engine
                    .as_ref()
                    .is_some_and(|old| Arc::ptr_eq(old, engine))
        })?;
        let tape = rows.swap_remove(at);
        if rows.is_empty() {
            self.rows.remove(&hash);
        }
        self.remove(&tape);
        self.lend(&tape);
        Some(tape)
    }
}
