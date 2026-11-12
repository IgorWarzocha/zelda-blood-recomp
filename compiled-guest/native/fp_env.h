#pragma once
#include "fiber.h"

// A migrated fiber must use the receiving worker's host environment, not
// the environment of the worker on which its C entry frame was created.
static inline void cg_host_fp(void) {
    CgFrame *host = cg_frame->previous ? cg_frame : cg_base;
    if (!host) host = cg_frame;
    fesetenv(&host->caller_fp);
}

static inline void cg_guest_fp(Cpu *c, const fenv_t *saved) {
    fesetenv(saved);
    rt_fpcr_sync(c);
}
