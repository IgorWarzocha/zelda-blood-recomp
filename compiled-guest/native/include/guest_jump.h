// Host-frame continuations only. The lifted SDK still owns the guest jmp_buf ABI,
// PAC validation, register restoration and longjmp's nonzero result.
#pragma once
#include <setjmp.h>
#include "cpu.h"

typedef struct RtGuestJump {
    jmp_buf *host;
    volatile struct RtGuestJump *previous;
    uint64_t pc, sp;
} RtGuestJump;

void rt_guest_jump_link(Cpu *c, volatile RtGuestJump *jump, jmp_buf *host, uint64_t pc);
void rt_guest_longjmp(Cpu *c) __attribute__((noreturn));
