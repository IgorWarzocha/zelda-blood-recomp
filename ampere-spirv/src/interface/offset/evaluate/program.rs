//! Source structure is shared. Numeric inputs and first-use order stay local.
use super::{Node, Operation, Plan, ScalarEvaluator, ScalarExpr, Variable, plan::Record};
use std::{borrow::Cow, collections::HashMap, ops::Deref, sync::Arc};
mod retention;
use super::plan::rows::Rows;
use retention::Retained;

/// Immutable scalar structure with no queued bytes, geometry or numeric facts.
#[derive(Clone, Default)]
pub struct ScalarProgram(Arc<Program>);

#[derive(Default)]
struct Program {
    plan: Plan,
    introductions: Vec<Introduction>,
    activations: retention::Activations,
}

impl Deref for Program {
    type Target = Plan;
    fn deref(&self) -> &Plan {
        &self.plan
    }
}

struct Introduction {
    children: Box<[usize]>,
    word: Option<usize>,
    variable: Option<usize>,
}

impl Introduction {
    fn new(plan: &Plan, record: &Record) -> Self {
        let node = record.expression.node();
        let children: Vec<&ScalarExpr> = match &*node {
            Node::Binary(_, a, b) | Node::Compare { a, b, .. } => vec![a, b],
            Node::Float(_, source) | Node::FirstActive { source, .. } => vec![source],
            Node::Range(range) => range.source.iter().collect(),
            Node::Select { yes, no, .. } => vec![yes, no],
            Node::Conditional { condition, yes, no } => vec![condition, yes, no],
            _ => Vec::new(),
        };
        Self {
            children: children
                .into_iter()
                .map(|child| plan.existing(child).unwrap())
                .collect(),
            word: match record.operation {
                Operation::Cbuf(word) => Some(word),
                _ => None,
            },
            variable: match record.operation {
                Operation::Variable(variable) | Operation::Select { variable, .. } => {
                    Some(variable)
                }
                _ => None,
            },
        }
    }
}

impl ScalarProgram {
    pub fn new<'a>(expressions: impl IntoIterator<Item = &'a ScalarExpr>) -> Self {
        let mut plan = Plan::default();
        for expression in expressions {
            plan.compile(expression);
        }
        let introductions = plan
            .nodes
            .iter()
            .map(|node| Introduction::new(&plan, node))
            .collect();
        Self(Arc::new(Program {
            plan,
            introductions,
            activations: Default::default(),
        }))
    }

    /// Cumulative immutable activation work; numeric facts are never counted as reuse.
    pub fn retention_totals() -> (u64, u64, u64, u64, u64, u64) {
        retention::totals()
    }

    /// Retained immutable continuations, separate from first-root products.
    pub fn continuation_totals() -> impl std::fmt::Display {
        retention::continuation_totals()
    }

    pub fn evaluator(&self, groups: [u32; 3], local: [u32; 3]) -> ScalarEvaluator {
        let mut evaluator = ScalarEvaluator::new(groups, local);
        evaluator.plan.shared = Some(self.0.clone());
        evaluator.plan.tracked = true;
        evaluator
    }

    /// Visit the original word coordinates of this admitted root, including
    /// all conditionals, without activating a numeric evaluator.
    pub fn visit_constant_words(
        &self,
        expression: &ScalarExpr,
        mut visit: impl FnMut(u8, u32),
    ) -> bool {
        let Some(root) = self.0.existing(expression) else {
            return false;
        };
        for &slot in &self.0.nodes[root].words {
            let (bank, byte) = self.0.words[slot];
            visit(bank, byte);
        }
        true
    }

    /// Evaluate a compiled uniform scalar DAG with a stack memo table, avoiding
    /// recursive `Arc`/`Cow<Node>` clones and drop glue on queued command reads.
    pub fn eval_queued_uniform(
        &self,
        expression: &ScalarExpr,
        read: &mut impl FnMut(u8, u32) -> Option<u32>,
    ) -> Option<u32> {
        let Some(root) = self.0.existing(expression) else {
            return expression.eval_queued_uniform(read);
        };
        let mut memo = [(usize::MAX, 0u32); 64];
        fn eval_node(
            nodes: &Rows<Record>,
            words: &Rows<(u8, u32)>,
            memo: &mut [(usize, u32); 64],
            id: usize,
            read: &mut impl FnMut(u8, u32) -> Option<u32>,
        ) -> Option<u32> {
            let slot = id & 63;
            if memo[slot].0 == id {
                return Some(memo[slot].1);
            }
            let val = match nodes[id].operation {
                Operation::Constant(value) => value,
                Operation::Cbuf(word) => {
                    let (bank, byte) = words[word];
                    read(bank, byte)?
                }
                Operation::Binary(op, a, b) => {
                    let va = eval_node(nodes, words, memo, a, read)?;
                    let vb = eval_node(nodes, words, memo, b, read)?;
                    super::super::exact(op, va, vb)
                }
                Operation::Float(op, value) => {
                    let v = eval_node(nodes, words, memo, value, read)?;
                    super::unary(op, v)?
                }
                Operation::Compare(cmp, signed, a, b) => {
                    let va = eval_node(nodes, words, memo, a, read)?;
                    let vb = eval_node(nodes, words, memo, b, read)?;
                    super::super::comparison(cmp, signed, va, vb)
                }
                Operation::Conditional { condition, yes, no } => {
                    let cond = eval_node(nodes, words, memo, condition, read)?;
                    let branch = if cond != 0 { yes } else { no };
                    eval_node(nodes, words, memo, branch, read)?
                }
                Operation::Variable(_) | Operation::Select { .. } => return None,
            };
            memo[slot] = (id, val);
            Some(val)
        }
        eval_node(
            &self.0.plan.nodes,
            &self.0.plan.words,
            &mut memo,
            root,
            read,
        )
    }

    /// Immutable dependency membership, including every conditional arm.
    /// This supplies no word values or authority to observe mutable banks.
    pub fn constant_banks(&self) -> u32 {
        self.0
            .plan
            .words
            .iter()
            .fold(0, |mask, &(bank, _)| mask | 1 << bank)
    }
}

#[derive(Default)]
pub struct ScalarProgramWork {
    pub roots: u64,
    pub source_nodes: u64,
    pub private_nodes: u64,
}

#[derive(Clone, Default)]
struct Activation {
    plan: Plan,
    mapping: Mapping,
    dependencies: Rows<usize>,
}

impl Activation {
    fn from_prefix(prefix: &Arc<retention::Retained>) -> Self {
        Self {
            plan: prefix.activation.plan.clone(),
            mapping: Mapping::from_prefix(prefix),
            dependencies: prefix.activation.dependencies.clone(),
        }
    }
    fn seal(&mut self) {
        self.plan.nodes.seal();
        self.plan.words.seal();
        self.plan.variables.seal();
        self.mapping.sources.seal();
        self.dependencies.seal();
    }
}

enum Active {
    Private(Activation),
    Retained(Arc<retention::Retained>),
}

impl Default for Active {
    fn default() -> Self {
        Self::Private(Activation::default())
    }
}

impl Deref for Active {
    type Target = Activation;
    fn deref(&self) -> &Activation {
        match self {
            Self::Private(value) => value,
            Self::Retained(value) => &value.activation,
        }
    }
}

impl Active {
    fn make_mut(&mut self) -> &mut Activation {
        if let Self::Retained(value) = self {
            *self = Self::Private(Activation::from_prefix(value));
        }
        let Self::Private(value) = self else {
            unreachable!()
        };
        value
    }
}

#[derive(Default)]
pub(super) struct Owner {
    live: Active,
    // Private evaluators, including temporary replacements, build no mapping.
    shared: Option<Arc<Program>>,
    work: ScalarProgramWork,
    tracked: bool,
}

impl Deref for Owner {
    type Target = Plan;
    fn deref(&self) -> &Plan {
        &self.live.plan
    }
}

impl Owner {
    pub(super) fn compile(&mut self, expression: &ScalarExpr) -> usize {
        self.work.roots += u64::from(self.tracked);
        if let Some(source) = &self.shared {
            let identity = expression.runtime_identity();
            // These actual queried records retain their original expression
            // owners. Their exact identity proves membership without hashing.
            if let Some(&root) =
                self.live.dependencies.iter().find(|&&root| {
                    self.live.plan.nodes[root].expression.runtime_identity() == identity
                })
            {
                return root;
            }
            let before = self.live.plan.nodes.len();
            if let Some(hit) = source.activations.lookup(&self.live, identity) {
                let root = hit.root;
                self.work.source_nodes += (hit.activation.plan.nodes.len() - before) as u64;
                self.live = Active::Retained(hit);
                return root;
            }
            if let Some(root) = source.existing(expression) {
                let before = self.live.plan.nodes.len();
                let root = if before == 0 {
                    self.live = source.activations.start(source, root);
                    self.live.mapping.node(root).unwrap()
                } else if let Some(root) = self.live.mapping.node(root) {
                    root
                } else if let Active::Retained(previous) = &self.live {
                    // A continuation belongs to this exact original prefix.
                    // Earlier numeric arrays keep every original dense ID.
                    let previous = previous.clone();
                    self.live = source.activations.extend(source, &previous, root);
                    self.live.mapping.node(root).unwrap()
                } else {
                    let live = self.live.make_mut();
                    let before = live.plan.nodes.len();
                    let root = Self::activate(&mut live.plan, source, &mut live.mapping, root);
                    retention::private_growth(live.plan.nodes.len() - before);
                    root
                };
                self.work.source_nodes += (self.live.plan.nodes.len() - before) as u64;
                return root;
            }
            // An unseen expression keeps the original private compiler. Only
            // reached records are materialised, with their original dense IDs.
            let live = self.live.make_mut();
            Self::materialise(&mut live.plan, source, &live.mapping);
            self.shared = None;
        }
        let live = &mut self.live.make_mut().plan;
        let before = live.nodes.len();
        let root = live.compile(expression);
        if self.tracked {
            self.work.private_nodes += (live.nodes.len() - before) as u64;
        }
        root
    }

    fn activate(live: &mut Plan, source: &Program, mapping: &mut Mapping, id: usize) -> usize {
        if let Some(id) = mapping.node(id) {
            return id;
        }
        let node = &source.nodes[id];
        let introduction = &source.introductions[id];
        // Preserve first-visit DFS order from Plan::compile. Compact live
        // indices keep callbacks, Cartesian order and budgets unchanged while
        // scratch and activation work follow only reached source nodes.
        for &child in &introduction.children {
            Self::activate(live, source, mapping, child);
        }
        if let Some(word) = introduction.word
            && mapping.word(word).is_none()
        {
            let at = live.words.len();
            live.words.push(source.words[word]);
            mapping.words.insert(word, at);
        }
        if let Some(variable) = introduction.variable
            && mapping.variable(variable).is_none()
        {
            let at = live.variables.len();
            // Equal FirstActive expressions can share a variable even
            // when their source nodes have different allocation identities.
            // The first live introduction owns that variable's source.
            let value = match source.variables[variable] {
                Variable::FirstActive(_) => {
                    Variable::FirstActive(mapping.node(introduction.children[0]).unwrap())
                }
                Variable::Range {
                    source: Some(_),
                    min,
                    max,
                } => Variable::Range {
                    source: Some(mapping.node(introduction.children[0]).unwrap()),
                    min,
                    max,
                },
                value => value,
            };
            live.variables.push(value);
            mapping.variables.insert(variable, at);
        }
        let child = |id| mapping.node(id).unwrap();
        let operation = match node.operation {
            Operation::Constant(value) => Operation::Constant(value),
            Operation::Cbuf(word) => Operation::Cbuf(mapping.word(word).unwrap()),
            Operation::Variable(variable) => {
                Operation::Variable(mapping.variable(variable).unwrap())
            }
            Operation::Binary(op, a, b) => Operation::Binary(op, child(a), child(b)),
            Operation::Float(op, value) => Operation::Float(op, child(value)),
            Operation::Compare(op, signed, a, b) => {
                Operation::Compare(op, signed, child(a), child(b))
            }
            Operation::Select { variable, yes, no } => Operation::Select {
                variable: mapping.variable(variable).unwrap(),
                yes: child(yes),
                no: child(no),
            },
            Operation::Conditional { condition, yes, no } => Operation::Conditional {
                condition: child(condition),
                yes: child(yes),
                no: child(no),
            },
        };
        let at = live.nodes.len();
        live.nodes.push(Record {
            operation,
            // Dependency lists remain in the source owner. Only actual root
            // queries translate them, never every activated arithmetic node.
            variables: Vec::new(),
            words: Vec::new(),
            expression: node.expression.clone(),
        });
        mapping.nodes.insert(id, at);
        mapping.sources.push(id);
        at
    }

    pub(super) fn words(&self, root: usize) -> Cow<'_, [usize]> {
        self.dependencies(root, false)
    }

    pub(super) fn variables(&self, root: usize) -> Cow<'_, [usize]> {
        self.dependencies(root, true)
    }

    fn dependencies(&self, root: usize, variables: bool) -> Cow<'_, [usize]> {
        let node = &self.live.plan.nodes[root];
        if self.live.dependencies.binary_search(&root).is_ok() {
            return Cow::Borrowed(if variables {
                &node.variables
            } else {
                &node.words
            });
        }
        if let Some(source) = &self.shared {
            let node = &source.nodes[self.live.mapping.sources[root]];
            let original = if variables {
                &node.variables
            } else {
                &node.words
            };
            let mut indices: Vec<_> = original
                .iter()
                .map(|&id| {
                    if variables {
                        self.live.mapping.variable(id)
                    } else {
                        self.live.mapping.word(id)
                    }
                    .unwrap()
                })
                .collect();
            indices.sort_unstable();
            Cow::Owned(indices)
        } else {
            Cow::Borrowed(if variables {
                &node.variables
            } else {
                &node.words
            })
        }
    }

    fn materialise(live: &mut Plan, source: &Program, mapping: &Mapping) {
        for (node, &id) in live.nodes.iter_mut().zip(mapping.sources.iter()) {
            let original = &source.nodes[id];
            node.variables = original
                .variables
                .iter()
                .map(|&id| mapping.variable(id).unwrap())
                .collect();
            node.words = original
                .words
                .iter()
                .map(|&id| mapping.word(id).unwrap())
                .collect();
            node.variables.sort_unstable();
            node.words.sort_unstable();
        }
        for (id, node) in live.nodes.iter().enumerate() {
            live.identities
                .insert(node.expression.runtime_identity(), id);
        }
        for (key, id) in &source.variable_ids {
            if let Some(at) = mapping.variable(*id) {
                live.variable_ids.insert(key.clone(), at);
            }
        }
        live.word_ids.extend(
            live.words
                .iter()
                .copied()
                .enumerate()
                .map(|(id, key)| (key, id)),
        );
    }

    pub(super) fn take_work(&mut self) -> ScalarProgramWork {
        std::mem::take(&mut self.work)
    }
}

impl Drop for Owner {
    fn drop(&mut self) {
        if let (Some(source), Active::Retained(product)) = (&self.shared, &self.live) {
            source.activations.completed(product);
        }
    }
}

// A reached continuation owns only its new source-to-dense translations.
// Earlier IDs remain in the original immutable parent, never reconstructed.
#[derive(Clone, Default)]
struct Mapping {
    pub nodes: HashMap<usize, usize>,
    pub sources: Rows<usize>,
    pub words: HashMap<usize, usize>,
    pub variables: HashMap<usize, usize>,
    pub parent: Option<Arc<Retained>>,
}
impl Mapping {
    pub fn from_prefix(prefix: &Arc<Retained>) -> Self {
        Self {
            parent: Some(prefix.clone()),
            sources: prefix.activation.mapping.sources.clone(),
            ..Self::default()
        }
    }
    fn find(&self, key: usize, map: impl Fn(&Self) -> &HashMap<usize, usize>) -> Option<usize> {
        let mut current = self;
        loop {
            if let Some(&value) = map(current).get(&key) {
                return Some(value);
            }
            current = &current.parent.as_ref()?.activation.mapping;
        }
    }
    pub fn node(&self, key: usize) -> Option<usize> {
        self.find(key, |m| &m.nodes)
    }
    pub fn word(&self, key: usize) -> Option<usize> {
        self.find(key, |m| &m.words)
    }
    pub fn variable(&self, key: usize) -> Option<usize> {
        self.find(key, |m| &m.variables)
    }
}
