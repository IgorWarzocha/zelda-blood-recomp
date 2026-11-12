//! Private, selected-draw VS observation; normal outputs and guest control flow stay intact.
//! The 49,168-byte buffer holds a 16-byte header and 12 vertices x 64 instances x 64 bytes.
use super::Error;
use super::capture_spirv::*;
use std::collections::BTreeMap;

pub(super) const VERTICES: u32 = 12;
pub(super) const INSTANCE_CAPACITY: u32 = 64;
pub(super) const BUFFER_BYTES: u64 = 16 + VERTICES as u64 * INSTANCE_CAPACITY as u64 * 64;
// "VSC1": written last after the first invocation owns and fills its slot.
const COOKIE: u32 = 0x5653_4331;

pub(super) fn instrument(words: &[u32], address: u64) -> Result<Vec<u32>, Error> {
    let program = Program::parse(words, 0, address, BUFFER_BYTES)?;
    let layout = &program.layout;
    let vertex = layout.variable(1, 11, 42, 0, &[21, 32, 0])?;
    let instance = layout.variable(1, 11, 43, 0, &[21, 32, 0])?;
    let outputs = [(0, 3), (1, 3), (8, 0), (8, 1), (14, 0), (13, 0)]
        .map(|(loc, c)| layout.variable(3, 30, loc, c, &[22, 32]))
        .into_iter()
        .collect::<Result<Vec<_>, _>>()?;
    let (position, member, vector) = layout.position()?;
    let void = layout.find_type(&[19])?;
    let function_type = layout.find_type(&[33, void])?;
    let mut module = Module::new(words[3], layout)?;
    let uint = module.uint;
    let ulong = module.ulong;
    let float = module.float;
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
    let mut before = BTreeMap::new();
    for instruction in program.main() {
        if instruction.op == 253 {
            before.insert(instruction.at, module.call(helper, &[]));
        }
    }
    if before.is_empty() {
        return Err(fail("Vertex main has no observable return"));
    }
    program.splice(module, before, BTreeMap::new(), &[], &[])
}
