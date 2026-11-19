//! GPU-derived pointer selection is discovered at its actual consumer boundary.
use super::*;
use crate::native::DeviceSession;
use crate::native::asynchronous::NativeRoot;

impl Executor {
    pub(super) fn resolve_deferred_native_roots(
        &mut self,
        runtime: &DeviceSession,
        source: &n::Source,
        source_plan: &metadata::SourcePlan,
        banks: &mut Banks,
        roots: &mut [NativeRoot],
        transients: &mut Vec<u64>,
    ) -> Result<(), Error> {
        if !roots.iter().any(|root| root.deferred.is_some()) {
            return Ok(());
        }
        let cached_bounds = std::mem::take(&mut self.native_scalar_bounds);
        let mut values = values::Words::new(
            self,
            runtime,
            source,
            source_plan.analysis.program,
            banks,
            roots.first().and_then(|root| root.groups),
            cached_bounds,
        )
        .with_program(&source_plan.scalars);
        let result = (|| {
            // Reconcile captured pointer-table prefixes before evaluating their
            // nested words. A lost CPU slice does not erase the packet's retained
            // generation, and a mapped native buffer alone is not source coverage.
            for root in roots.iter_mut().filter(|root| root.captured_cpu) {
                if let (Some(proof), Some(range)) = (&root.proof, root.range)
                    && !proof.leaf
                    && let Some(range) = values.candidate_range(proof, range)?
                {
                    root.range = Some(range);
                }
            }
            for root in roots.iter_mut() {
                let Some(origin) = root.deferred.as_ref() else {
                    continue;
                };
                if let Some(pointer) = values.pointer_origin(origin)? {
                    if let Some(receipt) = &mut root.receipt {
                        receipt.replay_pointer = Some(pointer);
                        receipt.replay = "discovered-leaf-queued-coverage-unavailable";
                    }
                    if let (Some(proof), Some(range)) = (&root.proof, root.range)
                        && proof.pointer == pointer
                        && let Some(range) = values.candidate_range(proof, range)?
                    {
                        root.range = Some(range);
                        continue;
                    }
                    if let Some(range) = values.discovered_range(pointer, origin)? {
                        root.range = Some(range);
                        root.ordered_gpu = true;
                        root.proof = None;
                        root.captured_cpu = false;
                        root.declared = false;
                        // A physically observed pointer is selection evidence,
                        // not an extent proof. Keep the executed width/access guard.
                        if let Some(receipt) = &mut root.receipt {
                            *receipt =
                                crate::native::asynchronous::root_receipt::Receipt::new(origin);
                            receipt.capture = "deferred-at-queue";
                            receipt.replay = "ordered-gpu-pointer-resolved";
                            receipt.hop = origin.path.depth;
                            receipt.pointer = Some(pointer);
                            receipt.replay_pointer = Some(pointer);
                            receipt.range = Some((range.address, range.size));
                            receipt.pool = Some(runtime.gpu_pool(pointer)?);
                        }
                    }
                } else if let Some(receipt) = &mut root.receipt {
                    receipt.replay = "deferred-pointer-unavailable";
                }
            }
            Ok::<_, Error>(values.take_missing())
        })();
        self.native_scalar_bounds = values.into_bounds();
        let missing = result?;
        self.request_native_pointer_reads(
            runtime,
            PointerReadCaller::ShaderMemory,
            source.identity(),
            missing,
            transients,
        )
    }
}
