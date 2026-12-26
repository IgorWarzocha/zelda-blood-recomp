# Non-signal SysV continuations. No libc longjmp (which cannot resume a
# saved continuation across workers). No Blood function returns twice.
.text
.globl __wrap__setjmp
.hidden __wrap__setjmp
.type __wrap__setjmp,@function
__wrap__setjmp:
    movq %rbx, 0(%rdi)
    movq %rbp, 8(%rdi)
    movq %r12, 16(%rdi)
    movq %r13, 24(%rdi)
    movq %r14, 32(%rdi)
    movq %r15, 40(%rdi)
    leaq 8(%rsp), %rax
    movq %rax, 48(%rdi)
    movq (%rsp), %rax
    movq %rax, 56(%rdi)
    xorl %eax, %eax
    ret
.size __wrap__setjmp, .-__wrap__setjmp

.globl __wrap_longjmp
.hidden __wrap_longjmp
.type __wrap_longjmp,@function
__wrap_longjmp:
    movq 0(%rdi), %rbx
    movq 8(%rdi), %rbp
    movq 16(%rdi), %r12
    movq 24(%rdi), %r13
    movq 32(%rdi), %r14
    movq 40(%rdi), %r15
    movq 48(%rdi), %rsp
    movq 56(%rdi), %rdx
    movl %esi, %eax
    testl %eax, %eax
    jne 1f
    movl $1, %eax
1:
    jmpq *%rdx
.size __wrap_longjmp, .-__wrap_longjmp

# Entry owns the setjmp records for its complete lifetime. A tail jump
# must return through this frame rather than discarding any live record.
# RDI Cpu, R10D site count, R11 core. Core gets RSI=0 and RDX=resume PC (0
# initially). Core EAX: 0 return, 1 tail dispatch, 2 setjmp (pc=target,
# x30=resume PC). Guest longjmp resumes after the original BL.
# Cpu offsets: guest_jumps=344, x[30]=240, pc=264; Site=96 bytes.
.globl cg_native_cont_entry
.hidden cg_native_cont_entry
.type cg_native_cont_entry,@function
cg_native_cont_entry:
    .cfi_startproc
    pushq %rbp
    .cfi_def_cfa_offset 16
    .cfi_offset %rbp, -16
    movq %rsp, %rbp
    .cfi_def_cfa_register %rbp
    pushq %r12
    .cfi_offset %r12, -24
    pushq %r13
    .cfi_offset %r13, -32
    pushq %r14
    .cfi_offset %r14, -40
    pushq %r15
    .cfi_offset %r15, -48
    subq $16, %rsp
    movq 344(%rdi), %rax
    movq %rax, -40(%rbp)
    movq %rdi, %r12
    movq %r11, %r13
    movl %r10d, %r14d
    imulq $96, %r14, %rcx
    subq %rcx, %rsp
    movq %rsp, %rdi
    xorl %eax, %eax
    shrq $3, %rcx
    rep stosq
    xorl %r15d, %r15d
.Lrun_core:
    movq %r12, %rdi
    xorl %esi, %esi
    movq %r15, %rdx
    call *%r13
    testl %eax, %eax
    jz .Lclose
    cmpl $1, %eax
    je .Lcont_tail
    cmpl $2, %eax
    jne .Lbad
    movq 240(%r12), %r15
    testq %r15, %r15
    jz .Lbad
    movq %r12, %rdi
    movq %rsp, %rsi
    movq %r14, %rdx
    movq %r15, %rcx
    call *bridge_hot+208(%rip)
    testq %rax, %rax
    jz .Lbad
    movq %rax, %rdi
    call __wrap__setjmp
    testl %eax, %eax
    jnz .Lrun_core
    # This BL names a proven compiled target. Another ordinary dispatch
    # here could redirect Cpu.pc before the real SDK setjmp saves registers.
    movq 264(%r12), %rdi
    call cg_lookup
    testq %rax, %rax
    jz .Lbad
    movq %r12, %rdi
    call *%rax
    jmp .Lrun_core
.Lcont_tail:
    movq %r12, %rdi
    call rt_dispatch
.Lclose:
    movq -40(%rbp), %rax
    movq %rax, 344(%r12)
    leaq -32(%rbp), %rsp
    popq %r15
    .cfi_restore %r15
    popq %r14
    .cfi_restore %r14
    popq %r13
    .cfi_restore %r13
    popq %r12
    .cfi_restore %r12
    popq %rbp
    .cfi_def_cfa %rsp, 8
    .cfi_restore %rbp
    ret
.Lbad:
    .cfi_def_cfa %rbp, 16
    .cfi_offset %rbp, -16
    .cfi_offset %r12, -24
    .cfi_offset %r13, -32
    .cfi_offset %r14, -40
    .cfi_offset %r15, -48
    movq %r12, %rdi
    call bridge_cont_fault
    ud2
    .cfi_endproc
.size cg_native_cont_entry, .-cg_native_cont_entry
