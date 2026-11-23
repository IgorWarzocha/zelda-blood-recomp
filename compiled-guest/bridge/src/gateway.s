# Guest/service gateways. Call a Rust helper, then return, follow a proven
# tail target, restore a jump, or transfer the guest stack. The gateway
# never migrates or abandons a Rust frame.
.text
.macro op name, opcode
    .globl \name
    .hidden \name
    .type \name,@function
\name:
    movl $\opcode, %r8d
    jmp .Loperation
    .size \name, .-\name
.endm
op rt_dispatch, {dispatch}
op cg_dispatch_bound, {dispatch_bound}
op bridge_guest_returned, {returned}
op cg_callback, {callback}
op cg_stop_check, {stop}
op cg_checkpoint, {checkpoint}
op cg_checkpoint_host_call, {checkpoint_host}
op cg_try_service, {try_service}
op rt_svc, {svc}
op rt_spin_gate, {spin}
op rt_try_zero_pair, {zero_pair}
op rt_ticks, {ticks}
op rt_tick_hz, {tick_hz}
op rt_pacga, {pacga}
op rt_ticks_to_ns, {ticks_to_ns}
op rt_ns_to_ticks, {ns_to_ticks}
op rt_brk, {brk}
op rt_udf, {udf}
op rt_guest_longjmp, {longjmp}
op bridge_cont_fault, {cont_fault}
op fnprof_hit, {fnprof}

.type .Loperation,@function
.Loperation:
    .cfi_startproc
    pushq %rdi
    .cfi_def_cfa_offset 16
    # Only cg_callback returns a meaningful value after a fibre switch.
    # cg_checkpoint_host_call's success is the completed effect, never x0.
    subq $16, %rsp
    .cfi_def_cfa_offset 32
    movl %r8d, (%rsp)
    call bridge_operation
    testq %rdx, %rdx
    jz .Lreturn
    cmpq $1, %rdx
    je .Ltail
    cmpq $2, %rdx
    je .Ljump
    movq %rdx, %rdi
    movq %rax, %rsi
    call .Lswap_stack
    # This guest stack may now be running on another worker. Call a new
    # Rust entry to observe the receiving worker's TLS and retire the old claim.
    movq 16(%rsp), %rdi
    call bridge_resumed
    cmpq $2, %rdx
    je .Ljump
    cmpl ${checkpoint_host}, (%rsp)
    jne .Lreturn
    movl $1, %eax
.Lreturn:
    .cfi_remember_state
    addq $24, %rsp
    .cfi_def_cfa_offset 8
    ret
.Ltail:
    .cfi_restore_state
    addq $16, %rsp
    .cfi_def_cfa_offset 16
    popq %rdi
    .cfi_def_cfa_offset 8
    jmp *%rax
.Ljump:
    .cfi_def_cfa_offset 32
    movq %rax, %rdi
    movl $1, %esi
    jmp __wrap_longjmp
    .cfi_endproc
.size .Loperation, .-.Loperation

.globl cg_enter
.type cg_enter,@function
cg_enter:
    xor %esi, %esi
    xor %edx, %edx
    xor %ecx, %ecx
    jmp .Lenter
.size cg_enter, .-cg_enter

.globl cg_enter_fused
.type cg_enter_fused,@function
cg_enter_fused:
    movl $1, %esi
    xor %edx, %edx
    xor %ecx, %ecx
    jmp .Lenter
.size cg_enter_fused, .-cg_enter_fused

.globl cg_enter_leased
.type cg_enter_leased,@function
cg_enter_leased:
    movq %rsi, %rdx
    movl $1, %esi
    xor %ecx, %ecx
    jmp .Lenter
.size cg_enter_leased, .-cg_enter_leased

.globl cg_enter_recorded
.type cg_enter_recorded,@function
cg_enter_recorded:
    movq %rdx, %rcx
    movq %rsi, %rdx
    movl $1, %esi
    jmp .Lenter
.size cg_enter_recorded, .-cg_enter_recorded

.type .Lenter,@function
.Lenter:
    .cfi_startproc
    pushq %r12
    .cfi_def_cfa_offset 16
    .cfi_offset %r12, -16
    subq ${frame_bytes}, %rsp
    .cfi_def_cfa_offset {frame_bytes}+16
    movq %rcx, %r8
    movq %rdx, %rcx
    movl %esi, %edx
    movq %rdi, %rsi
    movq %rsp, %rdi
    call bridge_enter_begin
    movq %rax, %r12
    movq %rsp, %rdi
    call __wrap__setjmp
    testl %eax, %eax
    jnz .Lenter_end
    movq %r12, %rdi
    call rt_dispatch
    movq %r12, %rdi
    call bridge_guest_returned
.Lenter_end:
    movq %rsp, %rdi
    call bridge_enter_end
    addq ${frame_bytes}, %rsp
    .cfi_def_cfa_offset 16
    popq %r12
    .cfi_def_cfa_offset 8
    .cfi_restore %r12
    ret
    .cfi_endproc
.size .Lenter, .-.Lenter

.globl cg_native_entry
.hidden cg_native_entry
.type cg_native_entry,@function
cg_native_entry:
    .cfi_startproc
    pushq %rdi
    .cfi_def_cfa_offset 16
    callq *%r11
    popq %rdi
    .cfi_def_cfa_offset 8
    testl %eax, %eax
    jnz rt_dispatch
    ret
    .cfi_endproc
.size cg_native_entry, .-cg_native_entry

# Strict core result: 0 return, 1 unresolved tail, or a link-bound GuestFn.
# Pop the completed core frame before following either kind of tail.
.globl cg_native_route_entry
.hidden cg_native_route_entry
.type cg_native_route_entry,@function
cg_native_route_entry:
    .cfi_startproc
    pushq %rdi
    .cfi_def_cfa_offset 16
    callq *%r11
    popq %rdi
    .cfi_def_cfa_offset 8
    testq %rax, %rax
    jz .Lroute_return
    cmpq $1, %rax
    je rt_dispatch
    movq {cpu_pc}(%rdi), %rsi
    movq %rax, %rdx
    jmp cg_dispatch_bound
.Lroute_return:
    ret
    .cfi_endproc
.size cg_native_route_entry, .-cg_native_route_entry

# Save SysV callee-saved registers and the FP controls on the outgoing
# stack. The return PC belongs to the incoming stack (or its initial entry).
.type .Lswap_stack,@function
.Lswap_stack:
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
.size .Lswap_stack, .-.Lswap_stack

.globl bridge_stack_entry
.hidden bridge_stack_entry
.type bridge_stack_entry,@function
bridge_stack_entry:
    .cfi_startproc
    .cfi_undefined %rip
    subq $40, %rsp
    movq %r13, %rdi
    movq %rsp, %rsi
    call bridge_fiber_start
    movq (%rsp), %rdi
    movl 8(%rsp), %esi
    movq 16(%rsp), %rdx
    movq 24(%rsp), %rcx
    call .Lenter
    movq %r13, %rdi
    call bridge_fiber_finish
    movq %rdx, %rdi
    movq %rax, %rsi
    call .Lswap_stack
    ud2
    .cfi_endproc
.size bridge_stack_entry, .-bridge_stack_entry
