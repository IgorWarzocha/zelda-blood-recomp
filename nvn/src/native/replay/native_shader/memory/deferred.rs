//! GPU-derived pointer selection is discovered at its actual consumer boundary.
use super::*;
use crate::native::asynchronous::NativeRoot;

impl Executor {
    pub(super) fn resolve_deferred_native_roots(
        &mut self,
        runtime: &Runtime,
        source: &n::Source,
        info: n::ProgramInfo,
        roots: &mut [NativeRoot],
        transients: &mut Vec<u64>,
    ) -> Result<(), Error> {
        if !roots.iter().any(|root| root.deferred.is_some()) {
            return Ok(());
        }
        self.poll_native_pointer_reads(runtime)?;
        let cached_bounds = std::mem::take(&mut self.native_scalar_bounds);
        let mut values = values::Words::new(
            self,
            runtime,
            source,
            info,
            roots.first().and_then(|root| root.groups),
            cached_bounds,
        );
        for root in roots.iter_mut() {
            let Some(origin) = root.deferred.as_ref() else {
                continue;
            };
            if let Some(pointer) = values.pointer_origin(origin)? {
                if root
                    .proof
                    .as_ref()
                    .is_some_and(|proof| proof.pointer == pointer)
                    && root.range.is_some()
                {
                    continue;
                }
                if let Some(range) = values.discovered_range(pointer)? {
                    root.range = Some(range);
                    root.ordered_gpu = true;
                    root.proof = None;
                    root.captured_cpu = false;
                    root.declared = false;
                    // A physically observed pointer is selection evidence,
                    // not an extent proof. Keep the executed width/access guard.
                    if let Some(receipt) = &mut root.receipt {
                        *receipt = crate::native::asynchronous::root_receipt::Receipt::new(origin);
                        receipt.capture = "deferred-at-queue";
                        receipt.replay = "ordered-gpu-pointer-resolved";
                        receipt.hop = origin.path.depth;
                        receipt.pointer = Some(pointer);
                        receipt.replay_pointer = Some(pointer);
                        receipt.range = Some((range.address, range.size));
                        receipt.pool = Some(runtime.gpu_pool(pointer)?);
                    }
                }
            }
        }
        let missing = values.take_missing();
        self.native_scalar_bounds = values.into_bounds();
        self.request_native_pointer_reads(runtime, missing, transients)
    }
}
