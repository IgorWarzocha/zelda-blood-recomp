//! Prove the selected palette row from the executable output, not declarations.
use super::Selector;
use std::collections::{HashMap, HashSet};

#[derive(Clone, Copy)]
struct Instruction<'a> {
    op: u16,
    args: &'a [u32],
}

/// Unknown output aliases, values or control flow keep the complete palette.
/// The caller retains this immutable proof with the compiled executable.
pub fn selector_words(words: &[u32]) -> Selector {
    prove(words).unwrap_or(Selector::Dynamic)
}

fn instructions(words: &[u32]) -> Option<Vec<Instruction<'_>>> {
    if words.first() != Some(&0x0723_0203) || words.len() < 5 {
        return None;
    }
    let mut result = Vec::new();
    let mut at = 5;
    while let Some(&word) = words.get(at) {
        let count = (word >> 16) as usize;
        if count == 0 || count > words.len() - at {
            return None;
        }
        result.push(Instruction {
            op: word as u16,
            args: &words[at + 1..at + count],
        });
        at += count;
    }
    Some(result)
}

fn prove(words: &[u32]) -> Option<Selector> {
    let code = instructions(words)?;
    let mut output = None;
    let mut entry = None;
    let mut specs = HashMap::new();
    for i in &code {
        match (i.op, i.args) {
            // Decoration groups and member outputs need a separate alias proof.
            (73..=75, _) | (72, [_, _, 11, 4432]) => return None,
            (71, [id, 11, 4432]) => {
                if output.replace(*id).is_some_and(|old| old != *id) {
                    return None;
                }
            }
            (71, [id, 1, spec @ 0x5652_0000..=0x5652_000f]) => {
                specs.insert(*id, (*spec - 0x5652_0000) as u8);
            }
            (15, args) => {
                if entry.replace(args).is_some() {
                    return None;
                }
            }
            _ => {}
        }
    }
    let Some(output) = output else {
        return Some(Selector::DefaultZero);
    };
    let entry = entry?;
    // Vertex outputs are observed on normal return.
    // Geometry emits and per-primitive mesh arrays require their own write cuts.
    if entry.first() != Some(&0) || entry.len() < 4 {
        return None;
    }
    let name_end = entry[2..]
        .iter()
        .position(|word| word.to_le_bytes().contains(&0))?
        + 3;
    if !entry.get(name_end..)?.contains(&output) {
        return None;
    }
    let output_type = output_type(&code, output)?;
    let values = Values::new(&code, &specs, output_type);
    let mut blocks: Vec<Block> = Vec::new();
    let mut function = None;
    let mut selected = None;
    for i in &code {
        match (i.op, i.args) {
            (54, [_, id, _, _]) => function = Some(*id),
            (56, []) => {
                if function == Some(entry[1]) {
                    blocks.last()?.exit.as_ref()?;
                }
                function = None;
            }
            _ if function.is_none() => {
                // A global pointer initializer must not hide another output alias.
                if i.op == 59 && i.args.get(3) == Some(&output) {
                    return None;
                }
            }
            _ => {
                if i.args.contains(&output) && !matches!(i.op, 8 | 317) {
                    match (i.op, i.args) {
                        (62, [pointer, value, rest @ ..])
                            if *pointer == output && !rest.contains(&output) =>
                        {
                            if function != Some(entry[1]) {
                                return None;
                            }
                            let selector = values.constant(*value, &mut HashSet::new())?;
                            if selected
                                .replace(selector)
                                .is_some_and(|old| old != selector)
                            {
                                return None;
                            }
                            blocks.last_mut()?.writes = true;
                        }
                        (61, [_, _, pointer, ..]) if *pointer == output => {}
                        _ => return None,
                    }
                }
                if function == Some(entry[1]) {
                    append(&mut blocks, *i, &code)?;
                }
            }
        }
    }
    covers_returns(&blocks)?;
    Some(Selector::Constant(selected?))
}

fn output_type(code: &[Instruction<'_>], output: u32) -> Option<u32> {
    let pointer = code.iter().find_map(|i| match (i.op, i.args) {
        (59, [ty, id, 3]) if *id == output => Some(*ty),
        _ => None,
    })?;
    let scalar = code.iter().find_map(|i| match (i.op, i.args) {
        (32, [id, 3, scalar]) if *id == pointer => Some(*scalar),
        _ => None,
    })?;
    code.iter()
        .any(|i| matches!((i.op, i.args), (21, [id, 32, 0 | 1]) if *id == scalar))
        .then_some(scalar)
}

struct Values<'a> {
    specs: HashMap<u32, u8>,
    definitions: HashMap<u32, Instruction<'a>>,
}

impl<'a> Values<'a> {
    fn new(code: &[Instruction<'a>], decorations: &HashMap<u32, u8>, ty: u32) -> Self {
        let specs = code
            .iter()
            .filter_map(|i| match (i.op, i.args) {
                (50, [scalar, id, _]) if *scalar == ty => {
                    decorations.get(id).map(|selector| (*id, *selector))
                }
                _ => None,
            })
            .collect();
        let definitions = code
            .iter()
            .filter_map(|i| {
                (matches!(i.op, 83 | 169 | 245) && i.args.first() == Some(&ty))
                    .then(|| i.args.get(1).map(|id| (*id, *i)))
                    .flatten()
            })
            .collect();
        Self { specs, definitions }
    }

    fn constant(&self, id: u32, visiting: &mut HashSet<u32>) -> Option<u8> {
        if let Some(selector) = self.specs.get(&id) {
            return Some(*selector);
        }
        // Cycles and excessively deep expressions are unproved, never guessed.
        if visiting.len() >= 64 || !visiting.insert(id) {
            return None;
        }
        let i = self.definitions.get(&id)?;
        let (inputs, stride) = match (i.op, i.args) {
            (83, [_, _, input]) => (std::slice::from_ref(input), 1),
            (169, [_, _, _, _, _]) => (&i.args[3..5], 1),
            (245, args) if args.len() >= 4 && args.len() % 2 == 0 => (&args[2..], 2),
            _ => return None,
        };
        let mut result = None;
        for input in inputs.iter().step_by(stride) {
            let selector = self.constant(*input, visiting)?;
            if result.replace(selector).is_some_and(|old| old != selector) {
                return None;
            }
        }
        visiting.remove(&id);
        result
    }
}

struct Block {
    id: u32,
    writes: bool,
    exit: Option<Exit>,
}

enum Exit {
    Return,
    Unreachable,
    Edges(Vec<u32>),
}

fn append(blocks: &mut Vec<Block>, i: Instruction<'_>, code: &[Instruction<'_>]) -> Option<()> {
    if let (248, [id]) = (i.op, i.args) {
        if let Some(previous) = blocks.last() {
            previous.exit.as_ref()?;
        }
        blocks.push(Block {
            id: *id,
            writes: false,
            exit: None,
        });
        return Some(());
    }
    let Some(block) = blocks.last_mut() else {
        return matches!(i.op, 55 | 8 | 317).then_some(());
    };
    if block.exit.is_some() && !matches!(i.op, 8 | 317) {
        return None;
    }
    block.exit = match (i.op, i.args) {
        (249, [next]) => Some(Exit::Edges(vec![*next])),
        (250, [_, yes, no] | [_, yes, no, _, _]) => Some(Exit::Edges(vec![*yes, *no])),
        (251, [selector, default, cases @ ..]) => {
            let stride = switch_words(*selector, code)? + 1;
            if cases.len() % stride != 0 {
                return None;
            }
            let mut next = vec![*default];
            next.extend(cases.chunks_exact(stride).map(|case| case[stride - 1]));
            Some(Exit::Edges(next))
        }
        (253, []) => Some(Exit::Return),
        (255, []) => Some(Exit::Unreachable),
        (252 | 254 | 4416, _) => return None,
        _ => block.exit.take(),
    };
    Some(())
}

fn switch_words(selector: u32, code: &[Instruction<'_>]) -> Option<usize> {
    let ty = code.iter().find_map(|i| {
        // Only instructions whose first operands are ResultType, ResultId.
        (matches!(i.op, 43 | 50 | 55 | 57 | 61 | 83 | 128 | 130 | 132 | 134 | 135
            | 137..=139 | 169 | 194..=200 | 245)
            && i.args.get(1) == Some(&selector))
        .then(|| i.args[0])
    })?;
    code.iter().find_map(|i| match (i.op, i.args) {
        (21, [id, width @ (32 | 64), _]) if *id == ty => Some((*width / 32) as usize),
        _ => None,
    })
}

fn covers_returns(blocks: &[Block]) -> Option<()> {
    let first = blocks.first()?;
    let indices: HashMap<_, _> = blocks.iter().enumerate().map(|(i, b)| (b.id, i)).collect();
    if indices.len() != blocks.len() || !blocks.iter().any(|b| matches!(b.exit, Some(Exit::Return)))
    {
        return None;
    }
    for block in blocks {
        if let Exit::Edges(next) = block.exit.as_ref()? {
            if next.iter().any(|id| !indices.contains_key(id)) {
                return None;
            }
        }
    }
    // Follow only paths that have not written the proven value. Once a write
    // occurs, every possible later store is already proved equal above.
    let mut pending = vec![first.id];
    let mut seen = HashSet::new();
    while let Some(id) = pending.pop() {
        if !seen.insert(id) {
            continue;
        }
        let block = &blocks[*indices.get(&id)?];
        if block.writes {
            continue;
        }
        match block.exit.as_ref()? {
            Exit::Return => return None,
            Exit::Unreachable => {}
            Exit::Edges(next) => pending.extend(next),
        }
    }
    Some(())
}
