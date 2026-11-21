//! Link local patches during compilation, retaining every original draw site.
use super::*;

#[derive(Default)]
struct Compiler {
    steps: Vec<Step>,
    locals: HashMap<(ContextKey, ContextKey), Arc<Context>>,
    checked: BTreeSet<u64>,
    draws: usize,
    other_launches: usize,
    boundary_calls: usize,
}

impl ExecutionPlan {
    pub(in crate::graphics::guest_commands::list) fn compile(list: &List) -> Option<Arc<Self>> {
        let mut compiler = Compiler::default();
        compiler.append(list, &Context::default());
        if compiler.draws == 0 {
            // Static native lists already replay their retained Program owner.
            return None;
        }
        Some(Arc::new(Self {
            steps: compiler.steps.into_boxed_slice(),
            outgoing: Outgoing::new(&list.patch),
            draws: compiler.draws,
            other_launches: compiler.other_launches,
            boundary_calls: compiler.boundary_calls,
        }))
    }
}

impl Compiler {
    fn local(&mut self, base: &Context, prefix: &Context) -> Arc<Context> {
        self.locals
            .entry((base.identity(), prefix.identity()))
            .or_insert_with(|| Arc::new(base.apply(prefix)))
            .clone()
    }

    fn inputs(&mut self, local: &Context) {
        let missing: Box<[_]> = local
            .registers
            .deferred_addresses()
            .filter(|address| self.checked.insert(*address))
            .collect();
        if !missing.is_empty() {
            self.steps.push(Step::Inputs(missing));
        }
    }

    fn append(&mut self, list: &List, base: &Context) {
        for (index, part) in list.parts.iter().enumerate() {
            match part {
                Part::Barrier => {
                    let standalone = !matches!(
                        list.parts.get(index + 1),
                        Some(Part::Launch { .. } | Part::Barrier)
                    );
                    self.steps.push(Step::Barrier { standalone });
                }
                Part::Native(program) => self.steps.push(Step::Native(program.clone())),
                Part::Point(point) => self.steps.push(Step::Point(point.clone())),
                Part::Launch {
                    operation: Launch::Draw(draw),
                    prefix,
                    site,
                } => {
                    let local = self.local(base, prefix);
                    self.inputs(&local);
                    self.steps.push(Step::Draw {
                        draw: *draw,
                        site: site.as_ref().expect("recorded draw procedure site").clone(),
                        local,
                    });
                    self.draws += 1;
                }
                Part::Launch { prefix, .. } => {
                    let local = self.local(base, prefix);
                    self.inputs(&local);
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
                    let local = self.local(base, prefix);
                    if child.inline_launches {
                        self.inputs(&local);
                        self.append(child, &local);
                    } else if let Some(engine) = child.state_only {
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
