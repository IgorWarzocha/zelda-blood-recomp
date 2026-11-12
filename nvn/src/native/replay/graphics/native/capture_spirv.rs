//! Shared SPIR-V parsing, declaration ownership and observation-call splicing.
use super::Error;
use std::collections::{BTreeMap, BTreeSet};
pub(super) const PHYSICAL: u32 = 5349;
pub(super) fn fail(message: &str) -> Error {
    Error::Unsupported(format!("native output capture: {message}"))
}
pub(super) struct Module {
    pub(super) next: u32,
    pub(super) declarations: Vec<u32>,
    pub(super) body: Vec<u32>,
    pub(super) uint: u32,
    pub(super) ulong: u32,
    pub(super) bool_ty: u32,
    pub(super) float: u32,
    pub(super) void: u32,
    pub(super) physical_uint: u32,
    pub(super) constants: BTreeMap<u32, u32>,
}

impl Module {
    pub(super) fn new(next: u32, layout: &Layout) -> Result<Self, Error> {
        let uint = layout.find_type(&[21, 32, 0])?;
        Ok(Self {
            next,
            declarations: Vec::new(),
            body: Vec::new(),
            uint,
            ulong: layout.find_type(&[21, 64, 0])?,
            bool_ty: layout.find_type(&[20])?,
            float: layout.find_type(&[22, 32])?,
            void: layout.find_type(&[19])?,
            physical_uint: layout.find_type(&[32, PHYSICAL, uint])?,
            constants: BTreeMap::new(),
        })
    }

    pub(super) fn declare(&mut self, op: u32, args: &[u32]) -> u32 {
        let id = self.id();
        let mut fields = vec![id];
        fields.extend_from_slice(args);
        Self::emit(&mut self.declarations, op, &fields);
        id
    }

    pub(super) fn call(&mut self, helper: u32, args: &[u32]) -> Vec<u32> {
        let id = self.id();
        let mut fields = vec![self.void, id, helper];
        fields.extend_from_slice(args);
        let mut out = Vec::new();
        Self::emit(&mut out, 57, &fields);
        out
    }

    pub(super) fn id(&mut self) -> u32 {
        let id = self.next;
        self.next += 1;
        id
    }

    pub(super) fn emit(out: &mut Vec<u32>, op: u32, operands: &[u32]) {
        out.push(((operands.len() as u32 + 1) << 16) | op);
        out.extend_from_slice(operands);
    }

    pub(super) fn instruction(&mut self, op: u32, operands: &[u32]) {
        Self::emit(&mut self.body, op, operands);
    }

    pub(super) fn value(&mut self, op: u32, ty: u32, operands: &[u32]) -> u32 {
        let id = self.id();
        let mut args = vec![ty, id];
        args.extend_from_slice(operands);
        self.instruction(op, &args);
        id
    }

    pub(super) fn constant(&mut self, value: u32) -> u32 {
        if let Some(&id) = self.constants.get(&value) {
            return id;
        }
        let id = self.id();
        Self::emit(&mut self.declarations, 43, &[self.uint, id, value]);
        self.constants.insert(value, id);
        id
    }

    pub(super) fn pointer(&mut self, base: u32, word: u32) -> u32 {
        let word = self.value(113, self.ulong, &[word]);
        let four = self.constant(4);
        let four = self.value(113, self.ulong, &[four]);
        let bytes = self.value(132, self.ulong, &[word, four]);
        let address = self.value(128, self.ulong, &[base, bytes]);
        self.value(120, self.physical_uint, &[address])
    }

    pub(super) fn store(&mut self, base: u32, slot: u32, offset: u32, value: u32) {
        let offset = self.constant(offset);
        let word = self.value(128, self.uint, &[slot, offset]);
        let pointer = self.pointer(base, word);
        self.instruction(62, &[pointer, value, 2, 4]);
    }
}

#[derive(Default)]
pub(super) struct Layout {
    pub(super) types: BTreeMap<u32, Vec<u32>>,
    pub(super) variables: Vec<(u32, u32, u32)>,
    pub(super) decorations: BTreeMap<(u32, u32), u32>,
    pub(super) positions: Vec<(u32, u32)>,
    pub(super) blocks: BTreeSet<u32>,
}

impl Layout {
    pub(super) fn pointee(&self, pointer: u32, storage: u32) -> Option<u32> {
        let ty = self.types.get(&pointer)?;
        (ty.len() == 3 && ty[0] == 32 && ty[1] == storage).then_some(ty[2])
    }

    pub(super) fn scalar(&self, ty: u32, expected: &[u32]) -> bool {
        self.types.get(&ty).is_some_and(|value| value == expected)
    }

    pub(super) fn variable(
        &self,
        storage: u32,
        decoration: u32,
        value: u32,
        component: u32,
        expected: &[u32],
    ) -> Result<u32, Error> {
        let matches: Vec<_> = self
            .variables
            .iter()
            .filter(|&&(id, _, class)| {
                class == storage
                    && self.decorations.get(&(id, decoration)) == Some(&value)
                    && (decoration != 30
                        || self.decorations.get(&(id, 31)).copied().unwrap_or(0) == component)
            })
            .collect();
        if matches.len() != 1 {
            return Err(fail(
                "required input/output decoration is missing or ambiguous",
            ));
        }
        let &(id, pointer, _) = matches[0];
        let ty = self
            .pointee(pointer, storage)
            .ok_or_else(|| fail("invalid IO pointer type"))?;
        if !self.scalar(ty, expected) {
            return Err(fail("selected IO has an unsupported type"));
        }
        Ok(id)
    }

    pub(super) fn position(&self) -> Result<(u32, u32, u32), Error> {
        let mut matches = Vec::new();
        for &(id, pointer, storage) in &self.variables {
            if storage != 3 {
                continue;
            }
            let Some(structure) = self.pointee(pointer, 3) else {
                continue;
            };
            let Some(members) = self.types.get(&structure) else {
                continue;
            };
            if members.first() != Some(&30) || !self.blocks.contains(&structure) {
                continue;
            }
            for &(ty, member) in &self.positions {
                if ty != structure {
                    continue;
                }
                let vector = *members
                    .get(member as usize + 1)
                    .ok_or_else(|| fail("Position member is outside its structure"))?;
                let fields = self
                    .types
                    .get(&vector)
                    .ok_or_else(|| fail("missing Position type"))?;
                if fields.len() != 3
                    || fields[0] != 23
                    || fields[2] != 4
                    || !self.scalar(fields[1], &[22, 32])
                {
                    return Err(fail("Position must be a four-component F32 member"));
                }
                matches.push((id, member, vector));
            }
        }
        if matches.len() != 1 {
            return Err(fail("exactly one output Position block member is required"));
        }
        Ok(matches[0])
    }

    pub(super) fn find_type(&self, fields: &[u32]) -> Result<u32, Error> {
        self.types
            .iter()
            .find_map(|(&id, value)| (value == fields).then_some(id))
            .ok_or_else(|| fail("required scalar/function type is missing"))
    }
}

pub(super) struct Instruction<'a> {
    pub(super) at: usize,
    pub(super) op: u32,
    pub(super) args: &'a [u32],
    function: Option<u32>,
}
pub(super) struct Program<'a> {
    words: &'a [u32],
    pub(super) instructions: Vec<Instruction<'a>>,
    pub(super) layout: Layout,
    pub(super) entry: u32,
    entry_at: usize,
}

impl<'a> Program<'a> {
    pub(super) fn parse(
        words: &'a [u32],
        stage: u32,
        address: u64,
        bytes: u64,
    ) -> Result<Self, Error> {
        if address == 0 || address & 15 != 0 || address.checked_add(bytes).is_none() {
            return Err(fail(
                "capture BDA must be nonzero, 16-byte aligned and nonoverflowing",
            ));
        }
        if words.len() < 5 || words[0] != 0x07230203 || words[3] == 0 {
            return Err(fail("invalid SPIR-V header"));
        }
        let mut layout = Layout::default();
        let mut instructions = Vec::new();
        let mut entries = Vec::new();
        let mut capabilities = BTreeSet::new();
        let mut memory_model = false;
        let mut at = 5;
        let mut function = None;
        while at < words.len() {
            let count = (words[at] >> 16) as usize;
            if count == 0 || count > words.len() - at {
                return Err(fail("invalid SPIR-V instruction length"));
            }
            let op = words[at] & 0xffff;
            let args = &words[at + 1..at + count];
            match op {
                17 if args.len() == 1 => {
                    capabilities.insert(args[0]);
                }
                14 => memory_model = args == [5348, 3],
                15 if args.len() >= 3 && args[0] == stage => {
                    let name: Vec<_> = args[2..]
                        .iter()
                        .flat_map(|w| w.to_le_bytes())
                        .take_while(|&b| b != 0)
                        .collect();
                    if name == b"main" {
                        entries.push((args[1], at));
                    }
                }
                19..=33 if !args.is_empty() => {
                    let mut fields = vec![op];
                    fields.extend_from_slice(&args[1..]);
                    layout.types.insert(args[0], fields);
                }
                54 if args.len() >= 4 => function = Some(args[1]),
                54 => return Err(fail("invalid function declaration")),
                59 if args.len() >= 3 => layout.variables.push((args[1], args[0], args[2])),
                71 if args.len() == 3 && matches!(args[1], 11 | 30 | 31) => {
                    if layout
                        .decorations
                        .insert((args[0], args[1]), args[2])
                        .is_some()
                    {
                        return Err(fail("duplicate IO decoration"));
                    }
                }
                71 if args.len() == 2 && args[1] == 2 => {
                    layout.blocks.insert(args[0]);
                }
                72 if args.len() == 4 && args[2] == 11 && args[3] == 0 => {
                    layout.positions.push((args[0], args[1]))
                }
                _ => {}
            }
            instructions.push(Instruction {
                at,
                op,
                args,
                function,
            });
            if op == 56 {
                function = None;
            }
            at += count;
        }
        if !memory_model
            || entries.len() != 1
            || ![11, 5347, 5345, 5346]
                .iter()
                .all(|cap| capabilities.contains(cap))
        {
            return Err(fail(
                "expected selected main, physical Vulkan memory model, Int64 and device-scope capabilities",
            ));
        }
        Ok(Self {
            words,
            instructions,
            layout,
            entry: entries[0].0,
            entry_at: entries[0].1,
        })
    }

    pub(super) fn main(&self) -> impl Iterator<Item = &Instruction<'a>> {
        self.instructions
            .iter()
            .filter(|inst| inst.function == Some(self.entry))
    }

    pub(super) fn splice(
        &self,
        module: Module,
        before: BTreeMap<usize, Vec<u32>>,
        after: BTreeMap<usize, Vec<u32>>,
        interface: &[u32],
        decorations: &[u32],
    ) -> Result<Vec<u32>, Error> {
        let mut result = self.words[..5].to_vec();
        let mut declarations = false;
        let mut annotated = false;
        for inst in &self.instructions {
            if !annotated && (19..=33).contains(&inst.op) {
                result.extend_from_slice(decorations);
                annotated = true;
            }
            if !declarations && inst.op == 54 {
                result.extend_from_slice(&module.declarations);
                declarations = true;
            }
            if let Some(code) = before.get(&inst.at) {
                result.extend_from_slice(code);
            }
            if inst.at == self.entry_at && !interface.is_empty() {
                let mut args = inst.args.to_vec();
                args.extend_from_slice(interface);
                Module::emit(&mut result, 15, &args);
            } else {
                result.extend_from_slice(&self.words[inst.at..inst.at + inst.args.len() + 1]);
            }
            if let Some(code) = after.get(&inst.at) {
                result.extend_from_slice(code);
            }
        }
        if !declarations || !annotated {
            return Err(fail("module has no type/function section"));
        }
        result.extend_from_slice(&module.body);
        result[3] = module.next;
        Ok(result)
    }
}
