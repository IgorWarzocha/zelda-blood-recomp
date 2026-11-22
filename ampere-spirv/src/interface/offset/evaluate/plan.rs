//! Compile shared immutable expression nodes once into dense operation indices.
use super::*;
use std::collections::{BTreeMap, HashMap};
pub(super) mod rows;
use rows::Rows;

#[derive(Clone, Copy)]
pub(super) enum Operation {
    Constant(u32),
    Cbuf(usize),
    Variable(usize),
    Binary(ScalarOp, usize, usize),
    Float(FloatOp, usize),
    Compare(ScalarCmp, bool, usize, usize),
    Select {
        variable: usize,
        yes: usize,
        no: usize,
    },
    Conditional {
        condition: usize,
        yes: usize,
        no: usize,
    },
}

#[derive(Clone, Copy)]
pub(super) enum Variable {
    Builtin(ScalarBuiltin),
    FirstActive(usize),
    Range {
        source: Option<usize>,
        min: u32,
        max: u32,
    },
    Select,
}

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum VariableKey {
    Builtin(ScalarBuiltin),
    FirstActive(ScalarExpr),
    Range(usize),
    Select(ScalarExpr),
}

#[derive(Clone)]
pub(super) struct Record {
    pub operation: Operation,
    pub variables: Vec<usize>,
    pub words: Vec<usize>,
    // Every numeric node identity keeps its Arc witness alive, including nodes
    // introduced by later evaluate calls. An old allocation cannot become a hit.
    pub expression: ScalarExpr,
}

#[derive(Clone, Default)]
pub(super) struct Plan {
    pub nodes: Rows<Record>,
    pub variables: Rows<Variable>,
    pub words: Rows<(u8, u32)>,
    pub(super) identities: HashMap<usize, usize>,
    pub(super) variable_ids: BTreeMap<VariableKey, usize>,
    pub(super) word_ids: BTreeMap<(u8, u32), usize>,
}

impl Plan {
    pub(super) fn existing(&self, expression: &ScalarExpr) -> Option<usize> {
        self.identities.get(&expression.runtime_identity()).copied()
    }

    fn variable(&mut self, key: VariableKey, value: Variable) -> usize {
        if let Some(&id) = self.variable_ids.get(&key) {
            return id;
        }
        let id = self.variables.len();
        self.variables.push(value);
        self.variable_ids.insert(key, id);
        id
    }

    fn word(&mut self, bank: u8, byte: u32) -> usize {
        if let Some(&id) = self.word_ids.get(&(bank, byte)) {
            return id;
        }
        let id = self.words.len();
        self.words.push((bank, byte));
        self.word_ids.insert((bank, byte), id);
        id
    }

    pub fn compile(&mut self, expression: &ScalarExpr) -> usize {
        let identity = expression.runtime_identity();
        if let Some(&id) = self.identities.get(&identity) {
            return id;
        }
        let (operation, children, own_variable, own_word, inherit_variables) = match &*expression
            .node()
        {
            Node::Constant(value) => (Operation::Constant(*value), vec![], None, None, true),
            Node::Cbuf { bank, byte } => {
                let word = self.word(*bank, *byte);
                (Operation::Cbuf(word), vec![], None, Some(word), true)
            }
            Node::Builtin(builtin) => {
                let id = self.variable(VariableKey::Builtin(*builtin), Variable::Builtin(*builtin));
                (Operation::Variable(id), vec![], Some(id), None, false)
            }
            Node::FirstActive { source, .. } => {
                let source = self.compile(source);
                let id = self.variable(
                    VariableKey::FirstActive(expression.clone()),
                    Variable::FirstActive(source),
                );
                (Operation::Variable(id), vec![source], Some(id), None, false)
            }
            Node::Range(range) => {
                let source = range.source.as_ref().map(|source| self.compile(source));
                let id = self.variable(
                    VariableKey::Range(identity),
                    Variable::Range {
                        source,
                        min: range.min,
                        max: range.max,
                    },
                );
                (
                    Operation::Variable(id),
                    source.into_iter().collect(),
                    Some(id),
                    None,
                    false,
                )
            }
            Node::Binary(op, a, b) => {
                let (a, b) = (self.compile(a), self.compile(b));
                (Operation::Binary(*op, a, b), vec![a, b], None, None, true)
            }
            Node::Float(op, source) => {
                let source = self.compile(source);
                (
                    Operation::Float(*op, source),
                    vec![source],
                    None,
                    None,
                    true,
                )
            }
            Node::Compare { cmp, signed, a, b } => {
                let (a, b) = (self.compile(a), self.compile(b));
                (
                    Operation::Compare(*cmp, *signed, a, b),
                    vec![a, b],
                    None,
                    None,
                    true,
                )
            }
            Node::Select { yes, no, .. } => {
                let (yes, no) = (self.compile(yes), self.compile(no));
                let variable =
                    self.variable(VariableKey::Select(expression.clone()), Variable::Select);
                (
                    Operation::Select { variable, yes, no },
                    vec![yes, no],
                    Some(variable),
                    None,
                    true,
                )
            }
            Node::Conditional { condition, yes, no } => {
                let (condition, yes, no) =
                    (self.compile(condition), self.compile(yes), self.compile(no));
                (
                    Operation::Conditional { condition, yes, no },
                    vec![condition, yes, no],
                    None,
                    None,
                    true,
                )
            }
        };
        let mut variables: Vec<_> = own_variable.into_iter().collect();
        let mut words: Vec<_> = own_word.into_iter().collect();
        for child in children {
            if inherit_variables {
                variables.extend(&self.nodes[child].variables);
            }
            words.extend(&self.nodes[child].words);
        }
        variables.sort_unstable();
        variables.dedup();
        words.sort_unstable();
        words.dedup();
        let id = self.nodes.len();
        self.nodes.push(Record {
            operation,
            variables,
            words,
            expression: expression.clone(),
        });
        self.identities.insert(identity, id);
        id
    }
}
