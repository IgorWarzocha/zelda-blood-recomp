# Guest/service gateways. Call a Blood helper, then return, follow a proven
# tail target, restore a jump, or transfer the guest stack. The gateway
# never migrates or abandons a Blood frame.

.bss
.p2align 3
.globl bridge_hot
.hidden bridge_hot
bridge_hot:
    .space 264
.size bridge_hot, 264

# Compatibility for frozen generated chunks with FN_ENTER.
.p2align 2
.globl g_fnprof
.hidden g_fnprof
g_fnprof:
    .long 0
.size g_fnprof, 4

.text
.type bridge_init_hot,@function
bridge_init_hot:
    .cfi_startproc
    subq $8, %rsp
    .cfi_def_cfa_offset 16
    call bridge_hot_table
    movq %rax, %rsi
    leaq bridge_hot(%rip), %rdi
    movl $33, %ecx
    cld
    rep movsq
    addq $8, %rsp
    .cfi_def_cfa_offset 8
    ret
    .cfi_endproc
.size bridge_init_hot, .-bridge_init_hot

.section .init_array,"aw",@init_array
.p2align 3
.quad bridge_init_hot

.text
.macro gate name, off, completed=0
    .globl \name
    .hidden \name
    .type \name,@function
\name:
    .cfi_startproc
    pushq %rdi
    .cfi_def_cfa_offset 16
    call *bridge_hot+\off(%rip)
    .if \completed
    cmpq $2, %rdx
    ja .Lswitch_completed
    .endif
    jmp bridge_finish_action
    .cfi_endproc
    .size \name, .-\name
.endm

.macro tramp name, off
    .globl \name
    .hidden \name
    .type \name,@function
\name:
    jmp *bridge_hot+\off(%rip)
    .size \name, .-\name
.endm

.globl rt_dispatch
.hidden rt_dispatch
.type rt_dispatch,@function
rt_dispatch:
    .cfi_startproc
    pushq %rdi
    .cfi_def_cfa_offset 16
    call *bridge_hot+0(%rip)
    cmpq $1, %rdx
    jne bridge_finish_action
    popq %rdi
    .cfi_def_cfa_offset 8
    jmp *%rax
    .cfi_endproc
.size rt_dispatch, .-rt_dispatch

.globl cg_dispatch_bound
.hidden cg_dispatch_bound
.type cg_dispatch_bound,@function
cg_dispatch_bound:
    .cfi_startproc
    pushq %rdi
    .cfi_def_cfa_offset 16
    call *bridge_hot+8(%rip)
    cmpq $1, %rdx
    jne bridge_finish_action
    popq %rdi
    .cfi_def_cfa_offset 8
    jmp *%rax
    .cfi_endproc
.size cg_dispatch_bound, .-cg_dispatch_bound

gate bridge_guest_returned, 16

.globl cg_callback
.hidden cg_callback
.type cg_callback,@function
cg_callback:
    .cfi_startproc
    pushq %rdi
    .cfi_def_cfa_offset 16
    call *bridge_hot+24(%rip)
    testq %rdx, %rdx
    jnz bridge_finish_action
    addq $8, %rsp
    .cfi_def_cfa_offset 8
    ret
    .cfi_endproc
.size cg_callback, .-cg_callback

gate cg_stop_check, 32
gate cg_checkpoint, 40

.globl cg_checkpoint_host_call
.hidden cg_checkpoint_host_call
.type cg_checkpoint_host_call,@function
cg_checkpoint_host_call:
    .cfi_startproc
    pushq %rdi
    .cfi_def_cfa_offset 16
    call *bridge_hot+48(%rip)
    cmpq $2, %rdx
    ja .Lswitch_completed
    jmp bridge_finish_action
    .cfi_endproc
.size cg_checkpoint_host_call, .-cg_checkpoint_host_call

gate cg_try_service, 56

.globl rt_svc
.hidden rt_svc
.type rt_svc,@function
rt_svc:
    .cfi_startproc
    pushq %rdi
    .cfi_def_cfa_offset 16
    call *bridge_hot+64(%rip)
    testq %rdx, %rdx
    jnz bridge_finish_action
    addq $8, %rsp
    .cfi_def_cfa_offset 8
    ret
    .cfi_endproc
.size rt_svc, .-rt_svc

gate rt_spin_gate, 72
gate rt_try_zero_pair, 80
gate rt_ticks, 88
gate rt_tick_hz, 96
gate rt_pacga, 104
gate rt_ticks_to_ns, 112
gate rt_ns_to_ticks, 120
gate rt_brk, 128
gate rt_udf, 136
gate rt_guest_longjmp, 144
gate bridge_cont_fault, 152
gate fnprof_hit, 160

tramp cg_lookup, 216

.globl cg_native_leaf_admit
.hidden cg_native_leaf_admit
.type cg_native_leaf_admit,@function
cg_native_leaf_admit:
    jmp *bridge_hot+224(%rip)
.size cg_native_leaf_admit, .-cg_native_leaf_admit
tramp cg_guest_cpu_op, 232
tramp cg_guest_fp_value_v2, 240
tramp rt_scene_projection_phase, 248
tramp rt_guest_jump_link, 256

# Native code calls this after publishing a write to Cpu.fpcr (offset 320).
.globl cg_guest_fpcr_sync
.hidden cg_guest_fpcr_sync
.type cg_guest_fpcr_sync,@function
cg_guest_fpcr_sync:
    .cfi_startproc
    subq $8, %rsp
    .cfi_def_cfa_offset 16
    stmxcsr (%rsp)
    movl (%rsp), %eax
    movl %eax, %ecx
    andl $0xffff1fbf, %ecx
    testq $0x01000000, 320(%rdi)
    jz 1f
    orl $0x8040, %ecx
1:
    cmpl %ecx, %eax
    je 2f
    movl %ecx, (%rsp)
    ldmxcsr (%rsp)
2:
    addq $8, %rsp
    .cfi_def_cfa_offset 8
    ret
    .cfi_endproc
.size cg_guest_fpcr_sync, .-cg_guest_fpcr_sync

.type bridge_finish_action,@function
bridge_finish_action:
    .cfi_startproc
    .cfi_def_cfa_offset 16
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
    # Blood entry to observe the receiving worker's TLS and retire the old claim.
    movq (%rsp), %rdi
    call *bridge_hot+184(%rip)
    cmpq $2, %rdx
    je .Ljump
.Lreturn:
    .cfi_remember_state
    addq $8, %rsp
    .cfi_def_cfa_offset 8
    ret
.Ltail:
    .cfi_restore_state
    popq %rdi
    .cfi_def_cfa_offset 8
    jmp *%rax
.Ljump:
    .cfi_def_cfa_offset 16
    movq %rax, %rdi
    movl $1, %esi
    jmp __wrap_longjmp
.Lswitch_completed:
    # A checkpoint-host switch reports the completed host call, not guest x0.
    movq %rdx, %rdi
    movq %rax, %rsi
    call .Lswap_stack
    movq (%rsp), %rdi
    call *bridge_hot+184(%rip)
    cmpq $2, %rdx
    je .Ljump
    movl $1, %eax
    jmp .Lreturn
    .cfi_endproc
.size bridge_finish_action, .-bridge_finish_action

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

.globl cg_enter_resolved
.type cg_enter_resolved,@function
cg_enter_resolved:
    movq %rdx, %rcx
    movq %rsi, %rdx
    movl $1, %esi
    jmp .Lenter
.size cg_enter_resolved, .-cg_enter_resolved

# Frame is 256 bytes, offset 0 is stop: Jump ([u64; 8]).
.type .Lenter,@function
.Lenter:
    .cfi_startproc
    pushq %r12
    .cfi_def_cfa_offset 16
    .cfi_offset %r12, -16
    subq $256, %rsp
    .cfi_def_cfa_offset 272
    movq %rcx, %r8
    movq %rdx, %rcx
    movl %esi, %edx
    movq %rdi, %rsi
    movq %rsp, %rdi
    call *bridge_hot+168(%rip)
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
    call *bridge_hot+176(%rip)
    addq $256, %rsp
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
    movq 264(%rdi), %rsi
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
    call *bridge_hot+192(%rip)
    movq (%rsp), %rdi
    movl 8(%rsp), %esi
    movq 16(%rsp), %rdx
    movq 24(%rsp), %rcx
    call .Lenter
    movq %r13, %rdi
    call *bridge_hot+200(%rip)
    movq %rdx, %rdi
    movq %rax, %rsi
    call .Lswap_stack
    ud2
    .cfi_endproc
.size bridge_stack_entry, .-bridge_stack_entry
