//! Independent cores lower and compile concurrently. One owner publishes
//! definitions and receipts in entry order, using bounded storage credits carried by each
//! product. A slow early core cannot accumulate unbounded completed suffixes.
use super::worker::{Definition, Frozen, WorkerModule};
use super::*;
use cranelift_module::Module;
use std::{
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc,
    },
};

pub struct NativeEmission {
    pub entry: u64,
    pub coverage: RegionCoverage,
    pub source_map: Vec<NativeSourceRange>,
}

struct Compiled {
    definitions: Vec<Definition>,
    emission: NativeEmission,
    thunks: Vec<(u64, u64, u64)>,
}

struct Completed {
    index: usize,
    result: Result<Compiled, String>,
    _permit: workers::NativePermit,
}

#[derive(Clone)]
struct WorkerPlan {
    frozen: Arc<Frozen>,
    isa: cranelift_codegen::isa::OwnedTargetIsa,
    dispatch: FuncId,
    svc: FuncId,
    trampoline: FuncId,
    strict: Option<Arc<routes::StrictRoutes>>,
    leaf_admit: FuncId,
    leaves: Arc<BTreeMap<u64, leaf::Leaf>>,
    thunks: Arc<BTreeMap<u64, IndirectThunk>>,
}

impl WorkerPlan {
    fn compiler(&self) -> NativeCompiler<WorkerModule> {
        let module = WorkerModule::new(Arc::clone(&self.frozen));
        let ctx = module.make_context();
        NativeCompiler {
            module,
            ctx,
            frontend: FunctionBuilderContext::new(),
            isa: Arc::clone(&self.isa),
            dispatch: self.dispatch,
            svc: self.svc,
            trampoline: self.trampoline,
            strict: self.strict.clone(),
            leaf_admit: self.leaf_admit,
            leaves: Arc::clone(&self.leaves),
            thunks: Arc::clone(&self.thunks),
            summaries: strict_summaries::Summaries::default(),
            thunk_sites: Vec::new(),
            source_map: Vec::new(),
            capture: None,
        }
    }
}

impl NativeCompiler {
    /// Units follow the original inventory after procedure grouping.
    /// Capture/replay diagnostics keep their single data-definition owner.
    pub fn emit_parallel(
        &mut self,
        units: &[NativeUnit<'_>],
        jobs: &NativeJobs,
        mut published: impl FnMut(NativeEmission) -> Result<(), String>,
    ) -> Result<(), String> {
        if self.strict.is_none() || self.capture.is_some() {
            return Err("parallel emission requires uncaptured production routing".into());
        }
        let frozen = {
            let _permit = jobs.acquire()?;
            let mut final_at = BTreeMap::new();
            for (index, unit) in units.iter().enumerate() {
                unit.plan(self, &mut final_at, index)?;
            }
            Frozen::new(&self.module, Arc::clone(&self.isa), final_at)?
        };
        let plan = WorkerPlan {
            frozen,
            isa: Arc::clone(&self.isa),
            dispatch: self.dispatch,
            svc: self.svc,
            trampoline: self.trampoline,
            strict: self.strict.clone(),
            leaf_admit: self.leaf_admit,
            leaves: Arc::clone(&self.leaves),
            thunks: Arc::clone(&self.thunks),
        };
        let next = AtomicUsize::new(0);
        let cancelled = AtomicBool::new(false);
        let count = jobs.count().min(units.len());
        if count == 0 {
            return Ok(());
        }
        std::thread::scope(|scope| {
            let (send, receive) = mpsc::sync_channel::<Result<Completed, String>>(count);
            for worker in 0..count {
                let (send, plan) = (send.clone(), plan.clone());
                let (next, cancelled) = (&next, &cancelled);
                let spawn = std::thread::Builder::new()
                    .name(format!("native-{worker}"))
                    .spawn_scoped(scope, move || {
                        let mut compiler = plan.compiler();
                        loop {
                            if cancelled.load(Ordering::Acquire) {
                                break;
                            }
                            // Reserve storage before assigning an ordered
                            // index. Every predecessor then owns a path to
                            // publication even when the suffix fills its cap.
                            let permit = match jobs.reserve_output() {
                                Ok(permit) => permit,
                                Err(error) => {
                                    let _ = send.send(Err(error));
                                    break;
                                }
                            };
                            if cancelled.load(Ordering::Acquire) {
                                break;
                            }
                            let index = next.fetch_add(1, Ordering::Relaxed);
                            let Some(unit) = units.get(index) else {
                                break;
                            };
                            let cpu = match jobs.acquire() {
                                Ok(cpu) => cpu,
                                Err(error) => {
                                    let _ = send.send(Err(error));
                                    break;
                                }
                            };
                            let result = catch_unwind(AssertUnwindSafe(|| {
                                compiler.module.begin_unit(index);
                                let coverage = unit.compile(&mut compiler)?;
                                Ok(Compiled {
                                    definitions: std::mem::take(&mut compiler.module.definitions),
                                    emission: NativeEmission {
                                        entry: unit.entry(),
                                        coverage,
                                        source_map: std::mem::take(&mut compiler.source_map),
                                    },
                                    thunks: std::mem::take(&mut compiler.thunk_sites),
                                })
                            }))
                            .unwrap_or_else(|_| {
                                Err(format!(
                                    "native worker panicked at guest entry {:#x}",
                                    unit.entry(),
                                ))
                            });
                            drop(cpu);
                            let failed = result.is_err();
                            if send
                                .send(Ok(Completed {
                                    index,
                                    result,
                                    _permit: permit,
                                }))
                                .is_err()
                            {
                                break;
                            }
                            if failed {
                                break;
                            }
                        }
                    });
                if let Err(error) = spawn {
                    cancelled.store(true, Ordering::Release);
                    drop(receive);
                    return Err(format!("cannot start native worker: {error}"));
                }
            }
            drop(send);
            let mut pending = BTreeMap::new();
            let result = (|| {
                for wanted in 0..units.len() {
                    while !pending.contains_key(&wanted) {
                        let ready = receive
                            .recv()
                            .map_err(|_| "native workers stopped before publication")??;
                        pending.insert(ready.index, ready);
                    }
                    let Completed {
                        result, _permit, ..
                    } = pending.remove(&wanted).unwrap();
                    let compiled = result?;
                    let _cpu = jobs.acquire()?;
                    for definition in compiled.definitions {
                        definition.publish(&mut self.module)?;
                    }
                    self.thunk_sites.extend(compiled.thunks);
                    published(compiled.emission)?;
                    // Storage credit covers the accepted region through
                    // ordered publication. CPU credit covers actual work.
                    drop(_permit);
                }
                Ok(())
            })();
            cancelled.store(true, Ordering::Release);
            drop(receive);
            drop(pending);
            result
        })
    }
}
