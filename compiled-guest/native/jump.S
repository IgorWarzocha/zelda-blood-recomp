# Private, non-signal continuation ABI for the C island. POSIX libc longjmp
# cannot resume a setjmp from another pthread. These buffers hold only native
# SysV callee-saved registers, stack and return PC, so guest fibers may migrate.
# jmp_buf storage remains opaque to generated code; no libc fields are used.
.text
.hidden __wrap__setjmp
.globl __wrap__setjmp
.type __wrap__setjmp, @function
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
.hidden __wrap_longjmp
.globl __wrap_longjmp
.type __wrap_longjmp, @function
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
.section .note.GNU-stack,"",@progbits
