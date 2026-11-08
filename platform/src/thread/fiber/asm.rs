//! The `plat_fiber_swap` instruction sequence from `linux.c`.

std::arch::global_asm!(
    r#"
    .text
    .globl plat_fiber_swap
    .type plat_fiber_swap, @function
    .p2align 4
    plat_fiber_swap:
        pushq %rbp
        pushq %rbx
        pushq %r12
        pushq %r13
        pushq %r14
        pushq %r15
        subq $16, %rsp
        stmxcsr 8(%rsp)
        fnstcw (%rsp)
        movq %rsp, (%rdi)
        movq %rsi, %rsp
        fldcw (%rsp)
        ldmxcsr 8(%rsp)
        addq $16, %rsp
        popq %r15
        popq %r14
        popq %r13
        popq %r12
        popq %rbx
        popq %rbp
        ret
    .size plat_fiber_swap, .-plat_fiber_swap
    .globl plat_fiber_entry
    .type plat_fiber_entry, @function
    .p2align 4
    plat_fiber_entry:
        subq $8, %rsp
        movq %r13, %rdi
        callq *%r12
        ud2
    .size plat_fiber_entry, .-plat_fiber_entry
    "#,
    options(att_syntax),
);
