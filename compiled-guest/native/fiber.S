# Native SysV stack handoff, matching platform/src/thread/fiber/asm.rs.
# Entry and suspended frames belong to C, not to a Rust closure.
.text
.hidden cg_swap_stack
.globl cg_swap_stack
.type cg_swap_stack, @function
cg_swap_stack:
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
.size cg_swap_stack, .-cg_swap_stack
.hidden cg_stack_entry
.globl cg_stack_entry
.type cg_stack_entry, @function
cg_stack_entry:
    subq $8, %rsp
    movq %r13, %rdi
    callq *%r12
    ud2
.size cg_stack_entry, .-cg_stack_entry
.section .note.GNU-stack,"",@progbits
