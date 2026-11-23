use cpu::Cpu;

#[unsafe(no_mangle)]
unsafe extern "C" fn cg_guest_cpu_op(cpu: *mut Cpu, operation: u32, word: u32) {
    // The native core publishes Cpu first. This callout is a single
    // instruction, not a service: it cannot dispatch or transfer stacks.
    lifter::runtime::guest_cpu_op(cpu, operation, word);
}
