use cpu::Cpu;

#[unsafe(no_mangle)]
unsafe extern "C" fn cg_guest_cpu_op(cpu: *mut Cpu, operation: u32, word: u32) {
    // The native core publishes Cpu first. This callout is a single
    // instruction, not a service: it cannot dispatch or transfer stacks.
    lifter::runtime::guest_cpu_op(cpu, operation, word);
}

#[unsafe(no_mangle)]
unsafe extern "C" fn cg_guest_fp_value_v2(
    fpcr: u64,
    recipe: u32,
    slot: *mut lifter::runtime::FpValueSlot,
) {
    // The lifter and evaluator own the same slot; the bridge never copies
    // it or reads the uninitialized inactive operands/output.
    lifter::runtime::fp_value(fpcr, recipe, slot);
}
