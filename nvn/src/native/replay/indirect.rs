//! Direct hardware argument fetch. Incompatible mappings retain the old decode path.
use super::{Error, Executor, Range};
use crate::native::DeviceSession;
use std::sync::atomic::{AtomicU64, Ordering};
use vk::graphics::IndirectBuffer;

pub(super) fn report(kind: &'static str, native: bool, reason: &'static str) {
    static DRAW_NATIVE: AtomicU64 = AtomicU64::new(0);
    static DRAW_FALLBACK: AtomicU64 = AtomicU64::new(0);
    static COMPUTE_NATIVE: AtomicU64 = AtomicU64::new(0);
    static COMPUTE_FALLBACK: AtomicU64 = AtomicU64::new(0);
    let count = match (kind, native) {
        ("draw", true) => &DRAW_NATIVE,
        ("draw", false) => &DRAW_FALLBACK,
        (_, true) => &COMPUTE_NATIVE,
        (_, false) => &COMPUTE_FALLBACK,
    }
    .fetch_add(1, Ordering::Relaxed)
        + 1;
    if count.is_power_of_two() {
        eprintln!(
            "nvn.indirect kind={kind} native={native} count={count} reason={reason} (path selections, not execution/completion)"
        );
    }
}

impl Executor {
    pub(super) fn indirect_arguments(
        &mut self,
        runtime: &DeviceSession,
        address: u64,
        size: u64,
    ) -> Result<Option<IndirectBuffer>, Error> {
        if let Some(error) = runtime.captured_storage_failure(Range { address, size })? {
            return Err(error.context("queued indirect parameter input"));
        }
        let spans = runtime.gpu_spans(address, size)?;
        let [span] = spans.as_slice() else {
            return Ok(None);
        };
        if span.offset % 4 != 0 {
            return Ok(None);
        }
        let mut transients = Vec::new();
        let binding =
            self.retained_indirect_input(runtime, Range { address, size }, &mut transients);
        if !binding
            .as_ref()
            .is_err_and(|error| error.renderer_failure())
        {
            for id in transients {
                self.gpu.destroy_buffer(id).map_err(Error::Renderer)?;
            }
        }
        let (buffer, offset, _) = binding?;
        Ok(Some(IndirectBuffer { buffer, offset }))
    }
}
