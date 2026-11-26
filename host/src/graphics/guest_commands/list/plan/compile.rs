//! Link local patches during compilation, retaining every original draw site.
use super::*;

#[derive(Default)]
struct Compiler {
    steps: Vec<Step>,
    locals: HashMap<(usize, ContextKey), Arc<LocalOwners>>,
    checked: BTreeSet<u64>,
    inputs_checked: Vec<bool>,
    draws: usize,
    other_launches: usize,
    sample_operations: usize,
    boundary_calls: usize,
}

impl ExecutionPlan {
    pub(in crate::graphics::guest_commands::list) fn compile(list: &List) -> Arc<Self> {
        let mut compiler = Compiler::default();
        compiler.append(list, &Arc::new(LocalOwners::default()));
        Arc::new(Self {
            steps: compiler.steps.into_boxed_slice(),
            outgoing: Outgoing::new(&list.patch),
            draws: compiler.draws,
            other_launches: compiler.other_launches,
            sample_operations: compiler.sample_operations,
            boundary_calls: compiler.boundary_calls,
        })
    }
}

impl Compiler {
    fn local(&mut self, base: &Arc<LocalOwners>, prefix: &Context) -> Arc<LocalOwners> {
        self.locals
            .entry((Arc::as_ptr(base) as usize, prefix.identity()))
            .or_insert_with(|| {
                let index = self.inputs_checked.len();
                self.inputs_checked.push(false);
                Arc::new(LocalOwners::append(base, prefix, index))
            })
            .clone()
    }

    fn inputs(&mut self, local: &LocalOwners) {
        // Every local has one compilation-owned dense ordinal. A later draw or
        // Samples step selects the same symbols; their first failure position
        // is already represented by its original Inputs step.
        let index = local.inputs_index.expect("compiled local input ordinal");
        if std::mem::replace(&mut self.inputs_checked[index], true) {
            return;
        }
        let missing: Box<[_]> = local
            .context
            .registers
            .deferred_addresses()
            .into_iter()
            .filter(|address| self.checked.insert(*address))
            .collect();
        if !missing.is_empty() {
            self.steps.push(Step::Inputs(missing));
        }
    }

    fn append(&mut self, list: &List, base: &Arc<LocalOwners>) {
        let mut cells = list.procedures.iter().flat_map(|product| product.cells());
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
                    ..
                } => {
                    let local = self.local(base, prefix);
                    self.inputs(&local);
                    self.steps.push(Step::Draw {
                        draw: *draw,
                        site: cells.next().expect("recorded draw cell").draw().clone(),
                        local,
                    });
                    self.draws += 1;
                }
                Part::Launch {
                    operation: Launch::Dispatch(dispatch),
                    prefix,
                    ..
                } => {
                    let local = self.local(base, prefix);
                    self.inputs(&local);
                    self.steps.push(Step::Dispatch {
                        dispatch: *dispatch,
                        site: cells
                            .next()
                            .expect("recorded dispatch cell")
                            .compute()
                            .clone(),
                        local,
                    });
                    self.other_launches += 1;
                }
                Part::Launch {
                    operation: Launch::Samples(destination),
                    prefix,
                    ..
                } => {
                    // Original symbolic-binding failures retain their source
                    // position, but the operation itself consumes no Context.
                    let local = self.local(base, prefix);
                    self.inputs(&local);
                    self.steps.push(Step::Samples {
                        destination: destination.clone(),
                    });
                    self.other_launches += 1;
                    self.sample_operations += 1;
                }
                Part::Launch {
                    operation: Launch::Clear(clear),
                    prefix,
                } => {
                    let local = self.local(base, prefix);
                    self.inputs(&local);
                    self.steps.push(Step::Clear {
                        clear: *clear,
                        local,
                    });
                    self.other_launches += 1;
                }
                Part::Launch {
                    operation: Launch::Texture(transfer),
                    prefix,
                } => {
                    let local = self.local(base, prefix);
                    self.inputs(&local);
                    self.steps.push(Step::Texture {
                        transfer: transfer.clone(),
                        local,
                    });
                    self.other_launches += 1;
                }
                Part::Call {
                    list: child,
                    prefix,
                } => {
                    let local = self.local(base, prefix);
                    if child.structure.inline_launches() {
                        self.inputs(&local);
                        self.append(child, &local);
                    } else if let Some(engine) = child.structure.state_only {
                        self.steps.push(Step::StateBoundary { engine });
                        self.inputs(&local);
                        self.append(child, &local);
                        let outgoing = self.local(&local, &child.patch);
                        self.inputs(&outgoing);
                    } else {
                        // These calls contain genuine points or opaque native work.
                        // Their boundary still drains before resolving the caller.
                        self.steps.push(Step::Call {
                            list: child.clone(),
                            local,
                        });
                        self.boundary_calls += 1;
                    }
                }
            }
        }
    }
}
