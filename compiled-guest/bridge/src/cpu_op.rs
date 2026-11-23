use cpu::Cpu;

#[unsafe(no_mangle)]
unsafe extern "C" fn cg_guest_cpu_op(cpu: *mut Cpu, operation: u32, word: u32) {
    // The native core publishes Cpu first. This callout is a single
    // instruction, not a service: it cannot dispatch or transfer stacks.
    lifter::runtime::guest_cpu_op(cpu, operation, word);
}

#[unsafe(no_mangle)]
extern "C" fn cg_guest_fp_value(fpcr: u64, recipe: u32, a: u128, b: u128, c: u128) -> u128 {
    lifter::runtime::fp_value(fpcr, recipe, a, b, c)
}
