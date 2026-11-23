use cpu::Cpu;

#[unsafe(no_mangle)]
unsafe extern "C" fn cg_guest_cpu_op(cpu: *mut Cpu, operation: u32, word: u32) {
    // The native core publishes Cpu first. This callout is a single
    // instruction, not a service: it cannot dispatch or transfer stacks.
    lifter::runtime::guest_cpu_op(cpu, operation, word);
}

#[unsafe(no_mangle)]
unsafe extern "C" fn cg_guest_fp_value(fpcr: u64, recipe: u32, slot: *mut u64) {
    use lifter::runtime::{FP_VALUE_OPERANDS, FP_VALUE_OUTPUT, fp_value};
    // The caller initializes only the operand words. Do not borrow or read
    // the output until it is written; neither pointer escapes this call.
    let input = slot.cast::<[[u64; 2]; FP_VALUE_OPERANDS]>().read();
    let result = fp_value(fpcr, recipe, input);
    slot.add(FP_VALUE_OUTPUT).cast::<[u64; 2]>().write(result);
}
