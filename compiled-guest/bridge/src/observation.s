# Entered by the dispatch gateway with the original Cpu pointer on its stack.
# Only assembly spans the original call. A stop/longjmp may abandon this frame,
# while a fiber transfer retains it on the original native guest stack.
.text
.globl bridge_observed_call
.hidden bridge_observed_call
.type bridge_observed_call,@function
bridge_observed_call:
    .cfi_startproc
    .cfi_def_cfa_offset 16
    subq $16, %rsp
    .cfi_def_cfa_offset 32
    movq %rax, (%rsp)
    movq 16(%rsp), %rdi
    call {begin}
    movq %rax, 8(%rsp)
    movq 16(%rsp), %rdi
    call *(%rsp)
    movq 8(%rsp), %rsi
    movq 16(%rsp), %rdi
    call {end}
    addq $24, %rsp
    .cfi_def_cfa_offset 8
    ret
    .cfi_endproc
.size bridge_observed_call, .-bridge_observed_call
.section .note.GNU-stack,"",@progbits
