//! Private, selected-draw VS observation; normal outputs and guest control flow stay intact.
//! The 49,168-byte buffer holds a 16-byte header and 12 vertices x 64 instances x 64 bytes.
use super::Error;
use std::collections::{BTreeMap, BTreeSet};

const PHYSICAL: u32 = 5349;
pub(super) const VERTICES: u32 = 12;
pub(super) const INSTANCE_CAPACITY: u32 = 64;
pub(super) const BUFFER_BYTES: u64 = 16 + VERTICES as u64 * INSTANCE_CAPACITY as u64 * 64;
// "VSC1": written last after the first invocation owns and fills its slot.
const COOKIE: u32 = 0x5653_4331;

fn fail(message: &str) -> Error {
    Error::Unsupported(format!("native vertex output capture: {message}"))
}

struct Module {
    next: u32,
    declarations: Vec<u32>,
    body: Vec<u32>,
    uint: u32,
    ulong: u32,
    bool_ty: u32,
    float: u32,
    physical_uint: u32,
    constants: BTreeMap<u32, u32>,
}

impl Module {
    fn id(&mut self) -> u32 {
        let id = self.next;
        self.next += 1;
        id
    }

    fn emit(out: &mut Vec<u32>, op: u32, operands: &[u32]) {
        out.push(((operands.len() as u32 + 1) << 16) | op);
        out.extend_from_slice(operands);
    }

    fn instruction(&mut self, op: u32, operands: &[u32]) {
        Self::emit(&mut self.body, op, operands);
    }

    fn value(&mut self, op: u32, ty: u32, operands: &[u32]) -> u32 {
        let id = self.id();
        let mut args = vec![ty, id];
        args.extend_from_slice(operands);
        self.instruction(op, &args);
        id
    }

    fn constant(&mut self, value: u32) -> u32 {
        if let Some(&id) = self.constants.get(&value) {
            return id;
        }
        let id = self.id();
        Self::emit(&mut self.declarations, 43, &[self.uint, id, value]);
        self.constants.insert(value, id);
        id
    }

    fn pointer(&mut self, base: u32, word: u32) -> u32 {
        let word = self.value(113, self.ulong, &[word]);
        let four = self.constant(4);
        let four = self.value(113, self.ulong, &[four]);
        let bytes = self.value(132, self.ulong, &[word, four]);
        let address = self.value(128, self.ulong, &[base, bytes]);
        self.value(120, self.physical_uint, &[address])
    }

    fn store(&mut self, base: u32, slot: u32, offset: u32, value: u32) {
        let offset = self.constant(offset);
        let word = self.value(128, self.uint, &[slot, offset]);
        let pointer = self.pointer(base, word);
        self.instruction(62, &[pointer, value, 2, 4]);
    }
}

#[derive(Default)]
struct Layout {
    types: BTreeMap<u32, Vec<u32>>,
    variables: Vec<(u32, u32, u32)>,
    decorations: BTreeMap<(u32, u32), u32>,
    positions: Vec<(u32, u32)>,
    blocks: BTreeSet<u32>,
}

impl Layout {
    fn pointee(&self, pointer: u32, storage: u32) -> Option<u32> {
        let ty = self.types.get(&pointer)?;
        (ty.len() == 3 && ty[0] == 32 && ty[1] == storage).then_some(ty[2])
    }

    fn scalar(&self, ty: u32, expected: &[u32]) -> bool {
        self.types.get(&ty).is_some_and(|value| value == expected)
    }

    fn variable(
        &self,
        storage: u32,
        decoration: u32,
        value: u32,
        component: u32,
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
        let expected = if storage == 1 {
            &[21, 32, 0][..]
        } else {
            &[22, 32][..]
        };
        if !self.scalar(ty, expected) {
            return Err(fail("selected IO must be scalar U32 input or F32 output"));
        }
        Ok(id)
    }

    fn position(&self) -> Result<(u32, u32, u32), Error> {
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

    fn find_type(&self, fields: &[u32]) -> Result<u32, Error> {
        self.types
            .iter()
            .find_map(|(&id, value)| (value == fields).then_some(id))
            .ok_or_else(|| fail("required scalar/function type is missing"))
    }
}

pub(super) fn instrument(words: &[u32], address: u64) -> Result<Vec<u32>, Error> {
    if address == 0 || address & 15 != 0 || address.checked_add(BUFFER_BYTES).is_none() {
        return Err(fail(
            "capture BDA must be nonzero, 16-byte aligned and nonoverflowing",
        ));
    }
    if words.len() < 5 || words[0] != 0x0723_0203 || words[3] == 0 {
        return Err(fail("invalid SPIR-V header"));
    }
    let mut layout = Layout::default();
    let mut instructions = Vec::new();
    let mut at = 5;
    let mut entries = Vec::new();
    let mut capabilities = BTreeSet::new();
    let mut memory_model = false;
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
            15 if args.len() >= 3 && args[0] == 0 => {
                let name: Vec<_> = args[2..]
                    .iter()
                    .flat_map(|w| w.to_le_bytes())
                    .take_while(|&byte| byte != 0)
                    .collect();
                if name == b"main" {
                    entries.push(args[1]);
                }
            }
            19..=33 if !args.is_empty() => {
                let mut fields = vec![op];
                fields.extend_from_slice(&args[1..]);
                layout.types.insert(args[0], fields);
            }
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
                layout.positions.push((args[0], args[1]));
            }
            _ => {}
        }
        instructions.push((at, count, op));
        at += count;
    }
    if !memory_model
        || entries.len() != 1
        || ![11, 5347, 5345, 5346]
            .iter()
            .all(|cap| capabilities.contains(cap))
    {
        return Err(fail(
            "expected Vertex main, physical Vulkan memory model, Int64 and device-scope capabilities",
        ));
    }
    let vertex = layout.variable(1, 11, 42, 0)?;
    let instance = layout.variable(1, 11, 43, 0)?;
    let outputs = [(0, 3), (1, 3), (8, 0), (8, 1), (14, 0), (13, 0)]
        .map(|(location, component)| layout.variable(3, 30, location, component))
        .into_iter()
        .collect::<Result<Vec<_>, _>>()?;
    let (position, member, vector) = layout.position()?;
    let void = layout.find_type(&[19])?;
    let function_type = layout.find_type(&[33, void])?;
    let uint = layout.find_type(&[21, 32, 0])?;
    let ulong = layout.find_type(&[21, 64, 0])?;
    let float = layout.find_type(&[22, 32])?;
    let mut module = Module {
        next: words[3],
        declarations: Vec::new(),
        body: Vec::new(),
        uint,
        ulong,
        bool_ty: layout.find_type(&[20])?,
        float,
        physical_uint: layout.find_type(&[32, PHYSICAL, uint])?,
        constants: BTreeMap::new(),
    };
    let output_vector = match layout.find_type(&[32, 3, vector]) {
        Ok(id) => id,
        Err(_) => {
            let id = module.id();
            Module::emit(&mut module.declarations, 32, &[id, 3, vector]);
            id
        }
    };
    let base = module.id();
    Module::emit(
        &mut module.declarations,
        43,
        &[ulong, base, address as u32, (address >> 32) as u32],
    );
    let helper = module.id();
    module.instruction(54, &[void, helper, 0, function_type]);
    let entry = module.id();
    module.instruction(248, &[entry]);
    let vid = module.value(61, uint, &[vertex]);
    let iid = module.value(61, uint, &[instance]);
    let vertices = module.constant(VERTICES);
    let instances = module.constant(INSTANCE_CAPACITY);
    let valid_vertex = module.value(176, module.bool_ty, &[vid, vertices]);
    let valid_instance = module.value(176, module.bool_ty, &[iid, instances]);
    let valid = module.value(167, module.bool_ty, &[valid_vertex, valid_instance]);
    let inside = module.id();
    let outside = module.id();
    let end = module.id();
    module.instruction(247, &[end, 0]);
    module.instruction(250, &[valid, inside, outside]);
    let zero = module.constant(0);
    let one = module.constant(1);
    module.instruction(248, &[outside]);
    let header = module.pointer(base, zero);
    module.value(234, uint, &[header, one, zero, one]);
    module.instruction(249, &[end]);
    module.instruction(248, &[inside]);
    let index = module.value(132, uint, &[iid, vertices]);
    let index = module.value(128, uint, &[index, vid]);
    let sixteen = module.constant(16);
    let slot = module.value(132, uint, &[index, sixteen]);
    let four = module.constant(4);
    let slot = module.value(128, uint, &[slot, four]);
    let counter = module.pointer(base, slot);
    let old = module.value(234, uint, &[counter, one, zero, one]);
    let first = module.value(170, module.bool_ty, &[old, zero]);
    let write = module.id();
    let done = module.id();
    module.instruction(247, &[done, 0]);
    module.instruction(250, &[first, write, done]);
    module.instruction(248, &[write]);
    module.store(base, slot, 2, vid);
    module.store(base, slot, 3, iid);
    let member = module.constant(member);
    let position = module.value(65, output_vector, &[position, member]);
    let clip = module.value(61, vector, &[position]);
    for component in 0..4 {
        let value = module.value(81, float, &[clip, component]);
        let bits = module.value(124, uint, &[value]);
        module.store(base, slot, 4 + component, bits);
    }
    for (index, output) in outputs.into_iter().enumerate() {
        let value = module.value(61, module.float, &[output]);
        let bits = module.value(124, uint, &[value]);
        module.store(base, slot, 8 + index as u32, bits);
    }
    module.store(base, slot, 14, zero);
    module.store(base, slot, 15, zero);
    let cookie = module.constant(COOKIE);
    module.store(base, slot, 1, cookie);
    module.instruction(249, &[done]);
    module.instruction(248, &[done]);
    module.instruction(249, &[end]);
    module.instruction(248, &[end]);
    module.instruction(253, &[]);
    module.instruction(56, &[]);
    let mut result = words[..5].to_vec();
    let mut current = None;
    let mut inserted = false;
    let mut returns = 0;
    for (at, count, op) in instructions {
        if op == 54 {
            if count < 5 {
                return Err(fail("invalid function declaration"));
            }
            if !inserted {
                result.extend_from_slice(&module.declarations);
                inserted = true;
            }
            current = Some(words[at + 2]);
        }
        if op == 253 && current == Some(entries[0]) {
            let call = module.id();
            Module::emit(&mut result, 57, &[void, call, helper]);
            returns += 1;
        }
        result.extend_from_slice(&words[at..at + count]);
        if op == 56 {
            current = None;
        }
    }
    if !inserted || returns == 0 {
        return Err(fail("Vertex main has no observable return"));
    }
    result.extend_from_slice(&module.body);
    result[3] = module.next;
    Ok(result)
}
