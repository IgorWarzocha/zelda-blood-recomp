#pragma once
#include "bridge.h"

typedef struct CgFiber CgFiber;
typedef struct {
    uint64_t address, entry, argument, stack, size;
} CgFiberSpec;

extern _Thread_local CgFrame *cg_base;
extern _Thread_local CgFiber *cg_current;

CG_EXPORT CgFiber *cg_fiber_new(const CgFiberSpec *, CgReply *);
CG_EXPORT int cg_fiber_finalize(CgFiber *);
CG_EXPORT void cg_fiber_unref(CgFiber *);
CG_EXPORT int cg_fiber_claim(CgFiber *);
CG_EXPORT void cg_fiber_release(CgFiber *);
CG_EXPORT uint32_t cg_fiber_status(const CgFiber *);
CG_EXPORT uint64_t cg_fiber_current(void);

void cg_fiber_switch(Cpu *, CgFiber *);
void cg_fiber_returned(Cpu *);
void cg_swap_stack(void **save, void *load);
void cg_stack_entry(void);
