//! Selected FS event observation. Calls surround real guest operations; no derivatives move.
use super::{Error, capture_spirv::*};
use std::collections::BTreeMap;

pub(super) const FS_CAPACITY: u32 = 64;
pub(super) const FS_BYTES: u64 = 64 + FS_CAPACITY as u64 * 128;
const COOKIE: u32 = 0x4653_4331; // FSC1; killsite is the original module word offset.

struct Trace {
    base: u32,
    index: u32,
    helper: u32,
    coord: u32,
    vector: u32,
    inputs: [u32; 6],
    outputs: [u32; 4],
}

fn increment(m: &mut Module, base: u32, offset: u32) -> u32 {
    let offset = m.constant(offset);
    let pointer = m.pointer(base, offset);
    let one = m.constant(1);
    let zero = m.constant(0);
    m.value(234, m.uint, &[pointer, one, zero, one])
}

fn read_slot(m: &mut Module, base: u32, slot: u32, offset: u32) -> u32 {
    let offset = m.constant(offset);
    let word = m.value(128, m.uint, &[slot, offset]);
    let pointer = m.pointer(base, word);
    m.value(61, m.uint, &[pointer, 2, 4])
}

fn scalar(m: &mut Module, base: u32, slot: u32, offset: u32, value: u32) {
    let bits = m.value(124, m.uint, &[value]);
    m.store(base, slot, offset, bits);
}

fn vector(m: &mut Module, base: u32, slot: u32, offset: u32, value: u32) {
    for component in 0..4 {
        let part = m.value(81, m.float, &[value, component]);
        scalar(m, base, slot, offset + component, part);
    }
}

// Kinds: entry, sample, threshold, kill, return. Each helper owns its own structured guards.
fn event(m: &mut Module, trace: &Trace, kind: usize, types: &[u32], signature: u32) -> u32 {
    let function = m.id();
    m.instruction(54, &[m.void, function, 0, signature]);
    let params: Vec<_> = types.iter().map(|&ty| m.value(55, ty, &[])).collect();
    let entry = m.id();
    m.instruction(248, &[entry]);
    let helper = m.value(61, m.bool_ty, &[trace.helper]);
    let active = m.id();
    let end = m.id();
    m.instruction(247, &[end, 0]);
    m.instruction(250, &[helper, end, active]);
    m.instruction(248, &[active]);
    let ordinal = increment(m, trace.base, [0, 3, 4, 1, 2][kind]);
    let index = if kind == 0 {
        m.instruction(62, &[trace.index, ordinal]);
        ordinal
    } else {
        m.value(61, m.uint, &[trace.index])
    };
    let capacity = m.constant(FS_CAPACITY);
    let valid = m.value(176, m.bool_ty, &[index, capacity]);
    let inside = m.id();
    let outside = m.id();
    let done = m.id();
    m.instruction(247, &[done, 0]);
    m.instruction(250, &[valid, inside, outside]);
    m.instruction(248, &[outside]);
    if kind == 0 {
        increment(m, trace.base, 5);
    }
    m.instruction(249, &[done]);
    m.instruction(248, &[inside]);
    let stride = m.constant(32);
    let slot = m.value(132, m.uint, &[index, stride]);
    let header = m.constant(16);
    let slot = m.value(128, m.uint, &[slot, header]);
    match kind {
        0 => {
            m.store(trace.base, slot, 1, index);
            let coord = m.value(61, trace.vector, &[trace.coord]);
            vector(m, trace.base, slot, 2, coord);
            for (n, &input) in trace.inputs.iter().enumerate() {
                let value = m.value(61, m.float, &[input]);
                scalar(m, trace.base, slot, 6 + n as u32, value);
            }
            let cookie = m.constant(COOKIE);
            m.store(trace.base, slot, 25, cookie);
        }
        1 => {
            vector(m, trace.base, slot, 12, params[0]);
            m.store(trace.base, slot, 16, params[1]);
        }
        2 => {
            scalar(m, trace.base, slot, 17, params[0]);
            let one = m.constant(1);
            let zero = m.constant(0);
            let flag = m.value(169, m.uint, &[params[1], one, zero]);
            m.store(trace.base, slot, 18, flag);
            m.store(trace.base, slot, 19, params[2]);
        }
        3 => m.store(trace.base, slot, 24, params[0]),
        4 => {
            for (component, &output) in trace.outputs.iter().enumerate() {
                let value = m.value(61, m.float, &[output]);
                scalar(m, trace.base, slot, 20 + component as u32, value);
            }
        }
        _ => unreachable!(),
    }
    if kind == 1 || kind == 2 {
        let offset = if kind == 1 { 27 } else { 28 };
        let count = read_slot(m, trace.base, slot, offset);
        let one = m.constant(1);
        let count = m.value(128, m.uint, &[count, one]);
        m.store(trace.base, slot, offset, count);
    }
    let seen = read_slot(m, trace.base, slot, 0);
    let bit = m.constant(1 << kind);
    let seen = m.value(197, m.uint, &[seen, bit]);
    m.store(trace.base, slot, 0, seen);
    if kind >= 3 {
        let cookie = m.constant(COOKIE);
        m.store(trace.base, slot, 26, cookie);
    }
    m.instruction(249, &[done]);
    m.instruction(248, &[done]);
    m.instruction(249, &[end]);
    m.instruction(248, &[end]);
    m.instruction(253, &[]);
    m.instruction(56, &[]);
    function
}

fn builtin(layout: &Layout, value: u32, expected: &[u32]) -> Result<Option<u32>, Error> {
    let matches: Vec<_> = layout
        .variables
        .iter()
        .filter(|&&(id, _, storage)| {
            storage == 1 && layout.decorations.get(&(id, 11)) == Some(&value)
        })
        .collect();
    if matches.is_empty() {
        return Ok(None);
    }
    if matches.len() != 1 {
        return Err(fail("ambiguous fragment builtin"));
    }
    let &(id, pointer, _) = matches[0];
    let ty = layout
        .pointee(pointer, 1)
        .ok_or_else(|| fail("invalid fragment builtin pointer"))?;
    if !layout.scalar(ty, expected) {
        return Err(fail("unsupported fragment builtin type"));
    }
    Ok(Some(id))
}

pub(super) fn instrument(words: &[u32], address: u64) -> Result<Vec<u32>, Error> {
    let program = Program::parse(words, 4, address, FS_BYTES)?;
    let layout = &program.layout;
    let mut m = Module::new(words[3], layout)?;
    let vector_type = layout.find_type(&[23, m.float, 4])?;
    let coord = builtin(layout, 15, &[23, m.float, 4])?.ok_or_else(|| fail("missing FragCoord"))?;
    let inputs = [(0, 3), (1, 3), (8, 0), (8, 1), (14, 0), (13, 0)]
        .map(|(loc, c)| layout.variable(1, 30, loc, c, &[22, 32]))
        .into_iter()
        .collect::<Result<Vec<_>, _>>()?
        .try_into()
        .unwrap();
    let outputs = [0, 1, 2, 3]
        .map(|c| layout.variable(3, 30, 0, c, &[22, 32]))
        .into_iter()
        .collect::<Result<Vec<_>, _>>()?
        .try_into()
        .unwrap();
    let mut interface = Vec::new();
    let mut decorations = Vec::new();
    let helper = match builtin(layout, 23, &[20])? {
        Some(id) => id,
        None => {
            let pointer = layout
                .find_type(&[32, 1, m.bool_ty])
                .unwrap_or_else(|_| m.declare(32, &[1, m.bool_ty]));
            let id = m.id();
            Module::emit(&mut m.declarations, 59, &[pointer, id, 1]);
            Module::emit(&mut decorations, 71, &[id, 11, 23]);
            interface.push(id);
            id
        }
    };
    let pointer = layout
        .find_type(&[32, 6, m.uint])
        .unwrap_or_else(|_| m.declare(32, &[6, m.uint]));
    let index = m.id();
    let unobserved = m.constant(u32::MAX);
    Module::emit(&mut m.declarations, 59, &[pointer, index, 6, unobserved]);
    interface.push(index);
    let base = m.id();
    Module::emit(
        &mut m.declarations,
        43,
        &[m.ulong, base, address as u32, (address >> 32) as u32],
    );
    let trace = Trace {
        base,
        index,
        helper,
        coord,
        vector: vector_type,
        inputs,
        outputs,
    };
    let empty = layout.find_type(&[33, m.void])?;
    let sample_types = [vector_type, m.uint];
    let threshold_types = [m.float, m.bool_ty, m.uint];
    let kill_types = [m.uint];
    let mut signature = |types: &[u32]| {
        let mut fields = vec![m.void];
        fields.extend_from_slice(types);
        let mut key = vec![33];
        key.extend_from_slice(&fields);
        layout
            .find_type(&key)
            .unwrap_or_else(|_| m.declare(33, &fields))
    };
    let sample_signature = signature(&sample_types);
    let threshold_signature = signature(&threshold_types);
    let kill_signature = signature(&kill_types);
    let entry = event(&mut m, &trace, 0, &[], empty);
    let sample = event(&mut m, &trace, 1, &sample_types, sample_signature);
    let threshold = event(&mut m, &trace, 2, &threshold_types, threshold_signature);
    let kill = event(&mut m, &trace, 3, &kill_types, kill_signature);
    let finish = event(&mut m, &trace, 4, &[], empty);
    let float_constants: BTreeMap<_, _> = program
        .instructions
        .iter()
        .filter(|i| i.op == 43 && i.args.len() == 3 && i.args[0] == m.float)
        .map(|i| (i.args[1], i.args[2]))
        .collect();
    let mut before = BTreeMap::new();
    let mut after = BTreeMap::new();
    let mut counts = [0; 4];
    let mut first_block = false;
    let mut entry_inserted = false;
    for instruction in program.main() {
        let args = instruction.args;
        if !entry_inserted {
            if instruction.op == 248 {
                first_block = true;
                continue;
            }
            if first_block && !matches!(instruction.op, 59 | 8 | 317) {
                before.insert(instruction.at, m.call(entry, &[]));
                entry_inserted = true;
            }
        }
        match instruction.op {
            87 | 88 => {
                if args.len() < 4 || args[0] != vector_type {
                    return Err(fail("sample site must return F32 vec4"));
                }
                let site = m.constant(args[1]);
                after.insert(instruction.at, m.call(sample, &[args[1], site]));
                counts[0] += 1;
            }
            184 if args.len() == 4
                && float_constants.get(&args[3]) == Some(&1.0e-8f32.to_bits()) =>
            {
                if args[0] != m.bool_ty {
                    return Err(fail("threshold result must be bool"));
                }
                let site = m.constant(args[1]);
                after.insert(instruction.at, m.call(threshold, &[args[2], args[1], site]));
                counts[1] += 1;
            }
            252 => {
                let site = m.constant(instruction.at as u32);
                before
                    .entry(instruction.at)
                    .or_insert_with(Vec::new)
                    .extend(m.call(kill, &[site]));
                counts[2] += 1;
            }
            253 => {
                before
                    .entry(instruction.at)
                    .or_insert_with(Vec::new)
                    .extend(m.call(finish, &[]));
                counts[3] += 1;
            }
            _ => {}
        }
    }
    if !entry_inserted || counts != [2, 2, 3, 1] {
        return Err(fail(
            "selected FS requires two sample/two threshold/three kill/one return sites",
        ));
    }
    program.splice(m, before, after, &interface, &decorations)
}
