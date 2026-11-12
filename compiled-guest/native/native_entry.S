# Cranelift cores return EAX=0 for GuestFn return, EAX=1 with Cpu.pc set
# for external tail dispatch. R11 holds the core, RDI the Cpu. This frame
# belongs to the continuation island, never a Rust closure or destructor.
.text
.hidden cg_native_entry
.globl cg_native_entry
.type cg_native_entry, @function
cg_native_entry:
    .cfi_startproc
    pushq %rdi
    .cfi_def_cfa_offset 16
    callq *%r11
    popq %rdi
    .cfi_def_cfa_offset 8
    testl %eax, %eax
    jnz .Lnative_tail
    ret
.Lnative_tail:
    jmp rt_dispatch
    .cfi_endproc
.size cg_native_entry, .-cg_native_entry
.section .note.GNU-stack,"",@progbits
