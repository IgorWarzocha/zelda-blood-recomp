//! Link local patches during compilation, retaining every original draw site.
use super::*;

const RECENT_LOCALS: usize = 4;

struct Compiler {
    steps: Vec<Step>,
    recent_locals: [Option<((usize, ContextKey), Arc<LocalOwners>)>; RECENT_LOCALS],
    draws: usize,
    other_launches: usize,
    sample_operations: usize,
    boundary_calls: usize,
}

impl ExecutionPlan {
    pub(in crate::graphics::guest_commands::list) fn compile(list: &List) -> Arc<Self> {
        Self::compile_inner(list, true)
    }

    pub(in crate::graphics::guest_commands::list) fn compile_ephemeral(list: &List) -> Arc<Self> {
        Self::compile_inner(list, false)
    }

    fn compile_inner(list: &List, with_outgoing: bool) -> Arc<Self> {
        let mut compiler = Compiler {
            steps: Vec::with_capacity(list.parts.len()),
            recent_locals: [const { None }; RECENT_LOCALS],
            draws: 0,
            other_launches: 0,
            sample_operations: 0,
            boundary_calls: 0,
        };
        compiler.append(list, None);
        let self_contained_sources = compiler.steps.iter().all(|step| match step {
            Step::Draw { local, .. } => local.stage_writes() & 0b11 == 0b11,
            Step::Dispatch { local, .. } => local.stage_writes() & (1 << 5) != 0,
            Step::Call { .. } => false,
            _ => true,
        });
        Arc::new(Self {
            steps: compiler.steps.into_boxed_slice(),
            outgoing: with_outgoing.then(|| Outgoing::new(&list.patch)),
            draws: compiler.draws,
            other_launches: compiler.other_launches,
            sample_operations: compiler.sample_operations,
            boundary_calls: compiler.boundary_calls,
            self_contained_sources,
            local_analysis_ready: std::sync::atomic::AtomicBool::new(false),
        })
    }
}

#[inline]
fn empty_context_key() -> ContextKey {
    static KEY: std::sync::OnceLock<(usize, usize, texture_copy::Strides)> =
        std::sync::OnceLock::new();
    let &(g, r, s) = KEY.get_or_init(|| {
        let (g, r, s) = Context::default().identity();
        (g as usize, r as usize, s)
    });
    (g as *const _, r as *const _, s)
}

impl Compiler {
    fn local(&mut self, base: Option<&Arc<LocalOwners>>, prefix: &Context) -> Arc<LocalOwners> {
        let prefix_id = prefix.identity();
        if let Some(base) = base
            && prefix_id == empty_context_key()
        {
            return base.clone();
        }
        let key = (
            base.map_or(0, |owner| Arc::as_ptr(owner) as usize),
            prefix_id,
        );
        for idx in 0..RECENT_LOCALS {
            if let Some((cached_key, cached_owner)) = &self.recent_locals[idx]
                && *cached_key == key
            {
                let hit = cached_owner.clone();
                if idx != 0 {
                    self.recent_locals[..=idx].rotate_right(1);
                }
                return hit;
            }
        }
        let owner = Arc::new(LocalOwners::append(base, prefix));
        self.recent_locals.rotate_right(1);
        self.recent_locals[0] = Some((key, owner.clone()));
        owner
    }

    fn append(&mut self, list: &List, base: Option<&Arc<LocalOwners>>) {
        for (index, part) in list.parts.iter().enumerate() {
            match part {
                Part::Barrier(barrier) => {
                    let standalone = !matches!(
                        list.parts.get(index + 1),
                        Some(Part::Launch { .. } | Part::Barrier(_))
                    );
                    self.steps.push(Step::Barrier {
                        barrier: *barrier,
                        standalone,
                    });
                }
                Part::Native(program) => self.steps.push(Step::Native(program.clone())),
                Part::Point(point) => self.steps.push(Step::Point(point.clone())),
                Part::Launch {
                    operation: Launch::Draw(draw),
                    prefix,
                    site,
                    ..
                } => {
                    let local = self.local(base, prefix);
                    self.steps.push(Step::Draw {
                        draw: *draw,
                        site: site.as_ref().expect("recorded draw procedure site").clone(),
                        local,
                    });
                    self.draws += 1;
                }
                Part::Launch {
                    operation: Launch::Dispatch(dispatch),
                    prefix,
                    compute_site,
                    ..
                } => {
                    let local = self.local(base, prefix);
                    self.steps.push(Step::Dispatch {
                        dispatch: *dispatch,
                        site: compute_site
                            .as_ref()
                            .expect("recorded compute procedure site")
                            .clone(),
                        local,
                    });
                    self.other_launches += 1;
                }
                Part::Launch {
                    operation: Launch::Samples(destination),
                    ..
                } => {
                    self.steps.push(Step::Samples {
                        destination: *destination,
                    });
                    self.other_launches += 1;
                    self.sample_operations += 1;
                }
                Part::Launch {
                    operation: Launch::Timestamp { address, top },
                    ..
                } => {
                    self.steps.push(Step::Timestamp {
                        address: *address,
                        top: *top,
                    });
                    self.other_launches += 1;
                }
                Part::Launch { prefix, .. } => {
                    let local = self.local(base, prefix);
                    self.steps.push(Step::Launch {
                        source: list.parts.clone(),
                        index,
                        local,
                    });
                    self.other_launches += 1;
                }
                Part::Call {
                    list: child,
                    prefix,
                } => {
                    if child.inline_launches || !child.can_retain_variant() {
                        let local = self.local(base, prefix);
                        self.steps.reserve(child.parts.len());
                        self.append(child, Some(&local));
                    } else if let Some(engine) = child.state_only {
                        // Sealing proved that this entire subtree contains
                        // only setters and same-engine points. The recorder
                        // already folded its state writes into later prefixes.
                        if let Some(engine) = engine {
                            self.steps.push(Step::StateBoundary { engine });
                        }
                    } else {
                        // These calls contain genuine points or opaque native work.
                        // Their boundary still drains before resolving the caller.
                        let patch = base
                            .map_or_else(|| prefix.clone(), |base| base.full_patch().apply(prefix));
                        self.steps.push(Step::Call {
                            list: child.clone(),
                            patch: Box::new(patch),
                        });
                        self.boundary_calls += 1;
                    }
                }
            }
        }
    }
}
