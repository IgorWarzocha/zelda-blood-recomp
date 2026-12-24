#define _GNU_SOURCE

#include <dlfcn.h>
#include <errno.h>
#include <fcntl.h>
#include <limits.h>
#include <setjmp.h>
#include <signal.h>
#include <stdatomic.h>
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/prctl.h>
#include <sys/stat.h>
#include <ucontext.h>
#include <unistd.h>

#ifndef PR_SET_VMA
#define PR_SET_VMA 0x53564d41
#endif
#ifndef PR_SET_VMA_ANON_NAME
#define PR_SET_VMA_ANON_NAME 0
#endif
#ifndef MADV_COLLAPSE
#define MADV_COLLAPSE 25
#endif

/* ============================================================================
 * C ABI layouts matching `compiled-guest/src/{abi,image_abi,callback,fiber,
 * lease_service,recorder_service}.rs` and `blood/cpu/src/state.blood`.
 * ============================================================================ */

#define ZCG_ABI_VERSION_MIN 3u
#define ZCG_ABI_VERSION_MAX 4u
#define ZCG_CPU_SIZE 1024u
#define ZCG_CPU_ALIGN 16u

typedef struct {
    uint64_t value;
    uint32_t kind;
    uint32_t code;
    uint8_t message[256];
} ZcgReply;

typedef void (*ZcgCallbackFn)(
    void *context,
    void *cpu,
    uint32_t tag,
    uint64_t a,
    uint64_t b,
    ZcgReply *out
);
typedef uint64_t (*ZcgTicksFn)(void);
typedef uint32_t (*ZcgTickHzFn)(void);
typedef uint64_t (*ZcgPacgaFn)(uint64_t data, uint64_t modifier);

typedef struct {
    void *cpu;
    uint64_t entry;
    const uint64_t *overrides;
    size_t override_count;
    const _Atomic uint32_t *stop;
    void *context;
    ZcgCallbackFn callback;
    ZcgReply reply;
    ZcgTicksFn ticks;
    ZcgTickHzFn tick_hz;
    ZcgPacgaFn pacga;
} ZcgCall;

typedef struct {
    uint64_t value;
    uint64_t remaining_ns;
} ZcgServiceLease;

typedef ZcgServiceLease (*ZcgLeaseFn)(
    void *context,
    uint32_t svc,
    uint64_t x0,
    uint64_t pc
);

typedef struct {
    uint64_t remaining_ns;
    uint32_t result;
    uint32_t reserved;
} ZcgRecorderReceipt;

typedef struct {
    uint64_t ordinary;
    uint64_t recorder;
} ZcgHostCallSlot;

typedef ZcgRecorderReceipt (*ZcgRecordFn)(
    void *context,
    void *cpu,
    ZcgHostCallSlot slot
);

typedef struct {
    const ZcgHostCallSlot *slots;
    size_t slot_count;
    ZcgRecordFn invoke;
} ZcgRecorderService;

typedef struct {
    const char *name;
    uint64_t base;
    uint64_t size;
    uint64_t count;
} ZcgRawModule;

typedef struct {
    const char *name;
    const char *sha256;
} ZcgRawHash;

typedef struct {
    uint64_t address;
    uint32_t original;
    uint32_t replacement;
} ZcgImagePatch;

typedef struct {
    uint32_t version;
    uint32_t cpu_size;
    uint32_t cpu_align;
    uint32_t module_count;
    const ZcgRawModule *modules;
    size_t hash_count;
    const ZcgRawHash *hashes;
    size_t patch_count;
    const ZcgImagePatch *patches;
    uint64_t tick_hz;
} ZcgDescriptor;

typedef struct {
    const char *name;
    const char *env;
    uint32_t default_on;
} ZcgRawSet;

typedef struct {
    uint32_t version;
    uint32_t count;
    const ZcgRawSet *sets;
    uint64_t page;
} ZcgRawTable;

typedef struct {
    ZcgRawTable base;
    uint32_t scene_set;
    uint32_t scene_offset;
} ZcgRawTableV2;

typedef struct {
    size_t count;
    const uint64_t *pcs;
    const void *functions;
} ZcgEntryTable;

typedef struct {
    uint64_t requested;
    uint64_t actual;
    uint64_t lookup_hits;
    uint64_t lookup_misses;
    uint64_t ticks;
    uint64_t tick_hz;
    uint64_t pacga;
    uint64_t host_calls;
    uint64_t svc;
    uint64_t spin;
} ZcgCpuCounters;

typedef uint32_t (*ZcgDispatchPrepareFn)(void *dispatch);

typedef struct {
    ZcgCpuCounters counters;
    uint64_t start_ns;
    uint64_t remaining_ns;
    uint64_t address;
    ZcgDispatchPrepareFn prepare;
    uint32_t dispatched;
} ZcgDispatch;

typedef struct {
    uint64_t address;
    uint64_t entry;
    uint64_t argument;
    uint64_t stack;
    uint64_t size;
} ZcgFiberSpec;

typedef struct {
    uint64_t device;
    uint64_t inode;
    uint64_t size;
    int64_t modified;
    int64_t modified_ns;
    int64_t changed;
    int64_t changed_ns;
    uint32_t uid;
    uint32_t mode;
    uint32_t is_regular;
    uint32_t is_dir;
} ZcgFileStamp;

_Static_assert(sizeof(ZcgReply) == 272, "ZcgReply must be 272 bytes");
_Static_assert(offsetof(ZcgCall, stop) == 32, "ZcgCall.stop must be at offset 32");
_Static_assert(offsetof(ZcgCall, reply) == 56, "ZcgCall.reply must be at offset 56");
_Static_assert(offsetof(ZcgCall, ticks) == 328, "ZcgCall.ticks must be at offset 328");
_Static_assert(sizeof(ZcgCall) == 352, "ZcgCall must be 352 bytes");
_Static_assert(sizeof(ZcgServiceLease) == 16, "ZcgServiceLease must be 16 bytes");
_Static_assert(sizeof(ZcgRecorderReceipt) == 16, "ZcgRecorderReceipt must be 16 bytes");
_Static_assert(offsetof(ZcgRecorderReceipt, result) == 8, "ZcgRecorderReceipt.result must be at offset 8");
_Static_assert(sizeof(ZcgHostCallSlot) == 16, "ZcgHostCallSlot must be 16 bytes");
_Static_assert(sizeof(ZcgRecorderService) == 24, "ZcgRecorderService must be 24 bytes");
_Static_assert(sizeof(ZcgRawModule) == 32, "ZcgRawModule must be 32 bytes");
_Static_assert(sizeof(ZcgRawHash) == 16, "ZcgRawHash must be 16 bytes");
_Static_assert(sizeof(ZcgImagePatch) == 16, "ZcgImagePatch must be 16 bytes");
_Static_assert(offsetof(ZcgDescriptor, patches) == 48, "ZcgDescriptor.patches must be at offset 48");
_Static_assert(sizeof(ZcgDescriptor) == 64, "ZcgDescriptor must be 64 bytes");
_Static_assert(sizeof(ZcgRawSet) == 24, "ZcgRawSet must be 24 bytes");
_Static_assert(sizeof(ZcgRawTable) == 24, "ZcgRawTable must be 24 bytes");
_Static_assert(sizeof(ZcgRawTableV2) == 32, "ZcgRawTableV2 must be 32 bytes");
_Static_assert(sizeof(ZcgEntryTable) == 24, "ZcgEntryTable must be 24 bytes");
_Static_assert(sizeof(ZcgCpuCounters) == 80, "ZcgCpuCounters must be 80 bytes");
_Static_assert(offsetof(ZcgDispatch, prepare) == 104, "ZcgDispatch.prepare must be at offset 104");
_Static_assert(sizeof(ZcgDispatch) == 120, "ZcgDispatch must be 120 bytes");
_Static_assert(sizeof(ZcgFiberSpec) == 40, "ZcgFiberSpec must be 40 bytes");

/* ============================================================================
 * Lifted guest library symbols and refcounted handle
 * ============================================================================ */

typedef const ZcgDescriptor *(*ZcgDescribeFn)(void);
typedef void (*ZcgEnterFn)(ZcgCall *call);
typedef void (*ZcgEnterLeasedFn)(ZcgCall *call, ZcgLeaseFn lease);
typedef void (*ZcgEnterResolvedFn)(
    ZcgCall *call,
    ZcgLeaseFn lease,
    const ZcgRecorderService *recorder
);
typedef const ZcgRawTable *(*ZcgPatchTableFn)(void);
typedef int32_t (*ZcgConfigurePatchesFn)(const uint8_t *flags, size_t count);

typedef void *(*ZcgFiberNewFn)(const ZcgFiberSpec *spec, ZcgReply *out_reply);
typedef int32_t (*ZcgFiberMutateFn)(void *fiber);
typedef void (*ZcgFiberReleaseFn)(void *fiber);
typedef uint32_t (*ZcgFiberStatusFn)(const void *fiber);
typedef uint64_t (*ZcgFiberCurrentFn)(void);

typedef struct {
    _Atomic uint64_t refcount;
    _Atomic uint32_t stop;
    void *dl_handle;
    void *describe_sym;
    const ZcgDescriptor *desc;
    ZcgEnterFn enter;
    ZcgEnterLeasedFn enter_leased;
    ZcgEnterResolvedFn enter_resolved;
    bool has_fused;
    ZcgFiberNewFn fiber_new;
    ZcgFiberMutateFn fiber_finalize;
    ZcgFiberReleaseFn fiber_unref;
    ZcgFiberMutateFn fiber_claim;
    ZcgFiberReleaseFn fiber_release;
    ZcgFiberStatusFn fiber_status;
    ZcgFiberCurrentFn fiber_current;
} ZcgHandle;

static void zcg_copy_str(
    const char *src,
    uint8_t *dst,
    size_t cap,
    uint64_t *out_len
) {
    if (src == NULL) {
        if (out_len != NULL) {
            *out_len = 0;
        }
        return;
    }
    size_t n = strlen(src);
    if (n > cap) {
        n = cap;
    }
    if (n > 0 && dst != NULL) {
        memcpy(dst, src, n);
    }
    if (out_len != NULL) {
        *out_len = (uint64_t)n;
    }
}

static void zcg_copy_dlerror(uint8_t *err_buf, size_t err_cap, uint64_t *err_len) {
    const char *msg = dlerror();
    if (msg == NULL || msg[0] == '\0') {
        msg = "dynamic loader failed without a diagnostic";
    }
    zcg_copy_str(msg, err_buf, err_cap, err_len);
}

static void *zcg_require_sym(
    void *dl_handle,
    const char *name,
    uint8_t *err_buf,
    size_t err_cap,
    uint64_t *err_len
) {
    (void)dlerror();
    void *p = dlsym(dl_handle, name);
    if (p == NULL) {
        zcg_copy_dlerror(err_buf, err_cap, err_len);
    }
    return p;
}

uint64_t zcg_open(
    const char *path,
    uint8_t *err_buf,
    size_t err_cap,
    uint64_t *err_len
) {
    if (err_len != NULL) {
        *err_len = 0;
    }
    if (path == NULL || path[0] == '\0') {
        zcg_copy_str("empty guest library path", err_buf, err_cap, err_len);
        return 0;
    }
    (void)dlerror();
    void *dl_handle = dlopen(path, RTLD_NOW | RTLD_LOCAL);
    if (dl_handle == NULL) {
        zcg_copy_dlerror(err_buf, err_cap, err_len);
        return 0;
    }

    void *describe_sym = zcg_require_sym(dl_handle, "cg_describe", err_buf, err_cap, err_len);
    if (describe_sym == NULL) {
        dlclose(dl_handle);
        return 0;
    }

    void *fused_sym = dlsym(dl_handle, "cg_enter_fused");
    void *enter_sym = fused_sym;
    if (enter_sym == NULL) {
        enter_sym = zcg_require_sym(dl_handle, "cg_enter", err_buf, err_cap, err_len);
        if (enter_sym == NULL) {
            dlclose(dl_handle);
            return 0;
        }
    }
    void *leased_sym = dlsym(dl_handle, "cg_enter_leased");
    void *resolved_sym = dlsym(dl_handle, "cg_enter_resolved");

    ZcgDescribeFn describe = NULL;
    memcpy(&describe, &describe_sym, sizeof(describe));
    const ZcgDescriptor *desc = describe();
    if (desc == NULL) {
        zcg_copy_str("missing ABI descriptor", err_buf, err_cap, err_len);
        dlclose(dl_handle);
        return 0;
    }

    /* Read only the common version prefix before reading the rest. */
    uint32_t version = desc->version;
    if (version < ZCG_ABI_VERSION_MIN || version > ZCG_ABI_VERSION_MAX) {
        zcg_copy_str("incompatible compiled guest ABI version", err_buf, err_cap, err_len);
        dlclose(dl_handle);
        return 0;
    }

    if (desc->cpu_size != ZCG_CPU_SIZE
        || desc->cpu_align != ZCG_CPU_ALIGN
        || desc->module_count < 1u || desc->module_count > 16u
        || desc->modules == NULL
        || desc->hash_count < 1u || desc->hash_count > 32u
        || desc->hashes == NULL
        || desc->patch_count > 1000000u
        || (desc->patch_count != 0u && desc->patches == NULL)
        || desc->tick_hz < 1u || desc->tick_hz > (uint64_t)UINT32_MAX) {
        zcg_copy_str("incompatible compiled guest ABI", err_buf, err_cap, err_len);
        dlclose(dl_handle);
        return 0;
    }

    void *fn_new = zcg_require_sym(dl_handle, "cg_fiber_new", err_buf, err_cap, err_len);
    void *fn_fin = fn_new ? zcg_require_sym(dl_handle, "cg_fiber_finalize", err_buf, err_cap, err_len) : NULL;
    void *fn_unr = fn_fin ? zcg_require_sym(dl_handle, "cg_fiber_unref", err_buf, err_cap, err_len) : NULL;
    void *fn_clm = fn_unr ? zcg_require_sym(dl_handle, "cg_fiber_claim", err_buf, err_cap, err_len) : NULL;
    void *fn_rel = fn_clm ? zcg_require_sym(dl_handle, "cg_fiber_release", err_buf, err_cap, err_len) : NULL;
    void *fn_sts = fn_rel ? zcg_require_sym(dl_handle, "cg_fiber_status", err_buf, err_cap, err_len) : NULL;
    void *fn_cur = fn_sts ? zcg_require_sym(dl_handle, "cg_fiber_current", err_buf, err_cap, err_len) : NULL;
    if (fn_cur == NULL) {
        dlclose(dl_handle);
        return 0;
    }

    ZcgHandle *h = (ZcgHandle *)calloc(1, sizeof(ZcgHandle));
    if (h == NULL) {
        zcg_copy_str("out of memory allocating guest handle", err_buf, err_cap, err_len);
        dlclose(dl_handle);
        return 0;
    }

    atomic_init(&h->refcount, 1u);
    atomic_init(&h->stop, 0u);
    h->dl_handle = dl_handle;
    h->describe_sym = describe_sym;
    h->desc = desc;
    memcpy(&h->enter, &enter_sym, sizeof(h->enter));
    if (leased_sym != NULL) {
        memcpy(&h->enter_leased, &leased_sym, sizeof(h->enter_leased));
    }
    if (resolved_sym != NULL) {
        memcpy(&h->enter_resolved, &resolved_sym, sizeof(h->enter_resolved));
    }
    h->has_fused = (fused_sym != NULL);
    memcpy(&h->fiber_new, &fn_new, sizeof(h->fiber_new));
    memcpy(&h->fiber_finalize, &fn_fin, sizeof(h->fiber_finalize));
    memcpy(&h->fiber_unref, &fn_unr, sizeof(h->fiber_unref));
    memcpy(&h->fiber_claim, &fn_clm, sizeof(h->fiber_claim));
    memcpy(&h->fiber_release, &fn_rel, sizeof(h->fiber_release));
    memcpy(&h->fiber_status, &fn_sts, sizeof(h->fiber_status));
    memcpy(&h->fiber_current, &fn_cur, sizeof(h->fiber_current));

    return (uint64_t)(uintptr_t)h;
}

void zcg_retain(uint64_t handle) {
    ZcgHandle *h = (ZcgHandle *)(uintptr_t)handle;
    if (h == NULL) {
        return;
    }
    atomic_fetch_add_explicit(&h->refcount, 1u, memory_order_relaxed);
}

void zcg_release(uint64_t handle) {
    ZcgHandle *h = (ZcgHandle *)(uintptr_t)handle;
    if (h == NULL) {
        return;
    }
    if (atomic_fetch_sub_explicit(&h->refcount, 1u, memory_order_acq_rel) == 1u) {
        if (h->dl_handle != NULL) {
            dlclose(h->dl_handle);
        }
        free(h);
    }
}

int32_t zcg_desc_counts(
    uint64_t handle,
    uint32_t *out_version,
    uint32_t *out_modules,
    uint64_t *out_hashes,
    uint64_t *out_patches,
    uint64_t *out_tick_hz
) {
    const ZcgHandle *h = (const ZcgHandle *)(uintptr_t)handle;
    if (h == NULL || h->desc == NULL) {
        return -EINVAL;
    }
    if (out_version != NULL) *out_version = h->desc->version;
    if (out_modules != NULL) *out_modules = h->desc->module_count;
    if (out_hashes != NULL) *out_hashes = (uint64_t)h->desc->hash_count;
    if (out_patches != NULL) *out_patches = (uint64_t)h->desc->patch_count;
    if (out_tick_hz != NULL) *out_tick_hz = h->desc->tick_hz;
    return 0;
}

int32_t zcg_desc_module(
    uint64_t handle,
    uint32_t index,
    uint8_t *name_buf,
    size_t name_cap,
    uint64_t *name_len,
    uint64_t *out_base,
    uint64_t *out_size,
    uint64_t *out_count
) {
    const ZcgHandle *h = (const ZcgHandle *)(uintptr_t)handle;
    if (h == NULL || h->desc == NULL || index >= h->desc->module_count) {
        return -EINVAL;
    }
    const ZcgRawModule *m = &h->desc->modules[index];
    if (m->name == NULL || m->size == 0u || m->count == 0u || m->base > UINT64_MAX - m->size) {
        return -EPROTO;
    }
    zcg_copy_str(m->name, name_buf, name_cap, name_len);
    if (out_base != NULL) *out_base = m->base;
    if (out_size != NULL) *out_size = m->size;
    if (out_count != NULL) *out_count = m->count;
    return 0;
}

int32_t zcg_desc_hash(
    uint64_t handle,
    uint64_t index,
    uint8_t *name_buf,
    size_t name_cap,
    uint64_t *name_len,
    uint8_t *sha_buf,
    size_t sha_cap,
    uint64_t *sha_len
) {
    const ZcgHandle *h = (const ZcgHandle *)(uintptr_t)handle;
    if (h == NULL || h->desc == NULL || index >= (uint64_t)h->desc->hash_count) {
        return -EINVAL;
    }
    const ZcgRawHash *hash = &h->desc->hashes[index];
    if (hash->name == NULL || hash->sha256 == NULL) {
        return -EPROTO;
    }
    zcg_copy_str(hash->name, name_buf, name_cap, name_len);
    zcg_copy_str(hash->sha256, sha_buf, sha_cap, sha_len);
    return 0;
}

int32_t zcg_desc_patch(
    uint64_t handle,
    uint64_t index,
    ZcgImagePatch *out_patch
) {
    const ZcgHandle *h = (const ZcgHandle *)(uintptr_t)handle;
    if (h == NULL || h->desc == NULL || out_patch == NULL || index >= (uint64_t)h->desc->patch_count) {
        return -EINVAL;
    }
    *out_patch = h->desc->patches[index];
    return 0;
}

uint64_t zcg_describe_addr(uint64_t handle) {
    const ZcgHandle *h = (const ZcgHandle *)(uintptr_t)handle;
    if (h == NULL) {
        return 0;
    }
    return (uint64_t)(uintptr_t)h->describe_sym;
}

uint32_t zcg_capabilities(uint64_t handle) {
    const ZcgHandle *h = (const ZcgHandle *)(uintptr_t)handle;
    if (h == NULL) {
        return 0;
    }
    uint32_t bits = 0;
    if (h->has_fused) bits |= 1u;
    if (h->enter_leased != NULL) bits |= 2u;
    if (h->enter_resolved != NULL) bits |= 4u;
    return bits;
}

uint64_t zcg_dlsym(uint64_t handle, const char *symbol) {
    const ZcgHandle *h = (const ZcgHandle *)(uintptr_t)handle;
    if (h == NULL || h->dl_handle == NULL || symbol == NULL) {
        return 0;
    }
    return (uint64_t)(uintptr_t)dlsym(h->dl_handle, symbol);
}

void zcg_stop_request(uint64_t handle, uint32_t code) {
    ZcgHandle *h = (ZcgHandle *)(uintptr_t)handle;
    if (h == NULL) {
        return;
    }
    atomic_store_explicit(&h->stop, code == 0u ? 1u : code, memory_order_relaxed);
}

void zcg_stop_clear(uint64_t handle) {
    ZcgHandle *h = (ZcgHandle *)(uintptr_t)handle;
    if (h == NULL) {
        return;
    }
    atomic_store_explicit(&h->stop, 0u, memory_order_relaxed);
}

uint32_t zcg_stop_load(uint64_t handle) {
    const ZcgHandle *h = (const ZcgHandle *)(uintptr_t)handle;
    if (h == NULL) {
        return 0;
    }
    return atomic_load_explicit(&h->stop, memory_order_relaxed);
}

/* ============================================================================
 * Guest entry and fused dispatch bridge
 * ============================================================================ */

int32_t zcg_enter(
    uint64_t handle,
    void *cpu,
    uint64_t entry,
    const uint64_t *overrides,
    size_t override_count,
    uint64_t context,
    uint64_t callback_fn,
    uint64_t ticks_fn,
    uint64_t tick_hz_fn,
    uint64_t pacga_fn,
    uint64_t lease_fn,
    const ZcgHostCallSlot *rec_slots,
    size_t rec_slot_count,
    uint64_t rec_invoke_fn,
    ZcgReply *out_reply
) {
    ZcgHandle *h = (ZcgHandle *)(uintptr_t)handle;
    if (h == NULL || cpu == NULL || out_reply == NULL || callback_fn == 0u) {
        return -EINVAL;
    }

    ZcgCall call;
    memset(&call, 0, sizeof(call));
    call.cpu = cpu;
    call.entry = entry;
    call.overrides = overrides;
    call.override_count = override_count;
    call.stop = &h->stop;
    call.context = (void *)(uintptr_t)context;

    void *cb_ptr = (void *)(uintptr_t)callback_fn;
    memcpy(&call.callback, &cb_ptr, sizeof(call.callback));

    if (ticks_fn != 0u) {
        void *p = (void *)(uintptr_t)ticks_fn;
        memcpy(&call.ticks, &p, sizeof(call.ticks));
    }
    if (tick_hz_fn != 0u) {
        void *p = (void *)(uintptr_t)tick_hz_fn;
        memcpy(&call.tick_hz, &p, sizeof(call.tick_hz));
    }
    if (pacga_fn != 0u) {
        void *p = (void *)(uintptr_t)pacga_fn;
        memcpy(&call.pacga, &p, sizeof(call.pacga));
    }

    ZcgLeaseFn lease = NULL;
    if (lease_fn != 0u) {
        void *p = (void *)(uintptr_t)lease_fn;
        memcpy(&lease, &p, sizeof(lease));
    }

    if (h->enter_resolved != NULL && rec_invoke_fn != 0u) {
        ZcgRecorderService rec;
        rec.slots = rec_slots;
        rec.slot_count = rec_slot_count;
        void *p = (void *)(uintptr_t)rec_invoke_fn;
        memcpy(&rec.invoke, &p, sizeof(rec.invoke));
        h->enter_resolved(&call, lease, &rec);
    } else if (h->enter_leased != NULL && lease != NULL) {
        h->enter_leased(&call, lease);
    } else {
        h->enter(&call);
    }

    *out_reply = call.reply;
    return 0;
}

uint32_t zcg_dispatch_prepare(uint64_t dispatch_ptr) {
    ZcgDispatch *d = (ZcgDispatch *)(uintptr_t)dispatch_ptr;
    if (d == NULL || d->prepare == NULL) {
        return 0;
    }
    return d->prepare((void *)d);
}

/* ============================================================================
 * Generated patch table inspection and startup configuration
 * ============================================================================ */

int32_t zcg_patch_table_info(
    uint64_t handle,
    uint32_t *out_version,
    uint32_t *out_count,
    uint64_t *out_page,
    uint32_t *out_scene_set,
    uint32_t *out_scene_offset,
    uint8_t *err_buf,
    size_t err_cap,
    uint64_t *err_len
) {
    const ZcgHandle *h = (const ZcgHandle *)(uintptr_t)handle;
    if (err_len != NULL) *err_len = 0;
    if (h == NULL || h->dl_handle == NULL) {
        zcg_copy_str("invalid guest handle", err_buf, err_cap, err_len);
        return -EINVAL;
    }
    void *sym = zcg_require_sym(h->dl_handle, "cg_patch_table", err_buf, err_cap, err_len);
    if (sym == NULL) {
        return -ENOENT;
    }
    ZcgPatchTableFn get_table = NULL;
    memcpy(&get_table, &sym, sizeof(get_table));
    const ZcgRawTable *raw = get_table();
    if (raw == NULL) {
        zcg_copy_str("missing generated patch table", err_buf, err_cap, err_len);
        return -EPROTO;
    }
    if ((raw->version != 1u && raw->version != 2u)
        || raw->count > 65536u
        || raw->sets == NULL
        || (raw->page & 4095u) != 0u
        || (raw->count != 0u && raw->page == 0u)) {
        zcg_copy_str("invalid generated patch table", err_buf, err_cap, err_len);
        return -EPROTO;
    }
    uint32_t scene_set = UINT32_MAX;
    uint32_t scene_offset = 0;
    if (raw->version == 2u) {
        const ZcgRawTableV2 *ext = (const ZcgRawTableV2 *)raw;
        scene_set = ext->scene_set;
        scene_offset = ext->scene_offset;
        if (scene_set == UINT32_MAX) {
            if (scene_offset != 0u) {
                zcg_copy_str("invalid absent scene parameters", err_buf, err_cap, err_len);
                return -EPROTO;
            }
        } else if (scene_set >= raw->count || (scene_offset % 4u) != 0u || scene_offset > 4096u - 8u) {
            zcg_copy_str("invalid generated scene parameters", err_buf, err_cap, err_len);
            return -EPROTO;
        }
    }
    if (out_version != NULL) *out_version = raw->version;
    if (out_count != NULL) *out_count = raw->count;
    if (out_page != NULL) *out_page = raw->page;
    if (out_scene_set != NULL) *out_scene_set = scene_set;
    if (out_scene_offset != NULL) *out_scene_offset = scene_offset;
    return 0;
}

int32_t zcg_patch_table_set(
    uint64_t handle,
    uint32_t index,
    uint8_t *name_buf,
    size_t name_cap,
    uint64_t *name_len,
    uint8_t *env_buf,
    size_t env_cap,
    uint64_t *env_len,
    uint32_t *out_default_on
) {
    const ZcgHandle *h = (const ZcgHandle *)(uintptr_t)handle;
    if (h == NULL || h->dl_handle == NULL) {
        return -EINVAL;
    }
    void *sym = dlsym(h->dl_handle, "cg_patch_table");
    if (sym == NULL) {
        return -ENOENT;
    }
    ZcgPatchTableFn get_table = NULL;
    memcpy(&get_table, &sym, sizeof(get_table));
    const ZcgRawTable *raw = get_table();
    if (raw == NULL || raw->sets == NULL || index >= raw->count) {
        return -EINVAL;
    }
    const ZcgRawSet *set = &raw->sets[index];
    if (set->name == NULL || set->env == NULL || set->default_on > 1u) {
        return -EPROTO;
    }
    zcg_copy_str(set->name, name_buf, name_cap, name_len);
    zcg_copy_str(set->env, env_buf, env_cap, env_len);
    if (out_default_on != NULL) {
        *out_default_on = set->default_on;
    }
    return 0;
}

int32_t zcg_configure_patches(
    uint64_t handle,
    const uint8_t *flags,
    size_t count,
    uint8_t *err_buf,
    size_t err_cap,
    uint64_t *err_len
) {
    const ZcgHandle *h = (const ZcgHandle *)(uintptr_t)handle;
    if (err_len != NULL) *err_len = 0;
    if (h == NULL || h->dl_handle == NULL) {
        zcg_copy_str("invalid guest handle", err_buf, err_cap, err_len);
        return -EINVAL;
    }
    void *sym = zcg_require_sym(h->dl_handle, "cg_configure_patches", err_buf, err_cap, err_len);
    if (sym == NULL) {
        return -ENOENT;
    }
    ZcgConfigurePatchesFn configure = NULL;
    memcpy(&configure, &sym, sizeof(configure));
    if (configure(flags, count) != 1) {
        zcg_copy_str("generated patch configuration rejected", err_buf, err_cap, err_len);
        return -EINVAL;
    }
    return 0;
}

/* ============================================================================
 * Native fiber C bridge (`cg_fiber_*`)
 * ============================================================================ */

uint64_t zcg_fiber_new(uint64_t handle, const ZcgFiberSpec *spec, ZcgReply *out_reply) {
    const ZcgHandle *h = (const ZcgHandle *)(uintptr_t)handle;
    if (h == NULL || spec == NULL || out_reply == NULL) {
        return 0;
    }
    memset(out_reply, 0, sizeof(*out_reply));
    void *p = h->fiber_new(spec, out_reply);
    return (uint64_t)(uintptr_t)p;
}

int32_t zcg_fiber_finalize(uint64_t handle, uint64_t fiber_ptr) {
    const ZcgHandle *h = (const ZcgHandle *)(uintptr_t)handle;
    if (h == NULL || fiber_ptr == 0u) {
        return -1;
    }
    return h->fiber_finalize((void *)(uintptr_t)fiber_ptr);
}

void zcg_fiber_unref(uint64_t handle, uint64_t fiber_ptr) {
    const ZcgHandle *h = (const ZcgHandle *)(uintptr_t)handle;
    if (h == NULL || fiber_ptr == 0u) {
        return;
    }
    h->fiber_unref((void *)(uintptr_t)fiber_ptr);
}

int32_t zcg_fiber_claim(uint64_t handle, uint64_t fiber_ptr) {
    const ZcgHandle *h = (const ZcgHandle *)(uintptr_t)handle;
    if (h == NULL || fiber_ptr == 0u) {
        return -1;
    }
    return h->fiber_claim((void *)(uintptr_t)fiber_ptr);
}

void zcg_fiber_release(uint64_t handle, uint64_t fiber_ptr) {
    const ZcgHandle *h = (const ZcgHandle *)(uintptr_t)handle;
    if (h == NULL || fiber_ptr == 0u) {
        return;
    }
    h->fiber_release((void *)(uintptr_t)fiber_ptr);
}

uint32_t zcg_fiber_status(uint64_t handle, uint64_t fiber_ptr) {
    const ZcgHandle *h = (const ZcgHandle *)(uintptr_t)handle;
    if (h == NULL || fiber_ptr == 0u) {
        return 2u; /* finished */
    }
    return h->fiber_status((const void *)(uintptr_t)fiber_ptr);
}

uint64_t zcg_fiber_current(uint64_t handle) {
    const ZcgHandle *h = (const ZcgHandle *)(uintptr_t)handle;
    if (h == NULL) {
        return 0;
    }
    return h->fiber_current();
}

/* ============================================================================
 * POSIX SIGSEGV guard-page handler forwarding to Blood @c_fn(..., signal_safe: true)
 * ============================================================================ */

extern int32_t zcg_sigsegv_handler(uint64_t fault_addr, uint64_t fault_pc, int32_t si_code);

static _Atomic uint64_t g_guard_base = 0;
static _Atomic uint64_t g_guard_len = 0;
static _Atomic uint64_t g_fault_addr = 0;
static _Atomic uint64_t g_fault_pc = 0;
static _Atomic int32_t g_fault_si_code = 0;
static _Atomic uint64_t g_fault_count = 0;
static _Atomic uint64_t g_guard_hit_count = 0;
static _Atomic int32_t g_guard_installed = 0;
static struct sigaction g_prev_sigsegv;

static _Thread_local sigjmp_buf tl_probe_jmp;
static _Thread_local volatile sig_atomic_t tl_probe_armed = 0;

void zcg_guard_set_range(uint64_t base, uint64_t len) {
    atomic_store_explicit(&g_guard_base, base, memory_order_release);
    atomic_store_explicit(&g_guard_len, len, memory_order_release);
}

uint64_t zcg_guard_get_base(void) {
    return atomic_load_explicit(&g_guard_base, memory_order_acquire);
}

uint64_t zcg_guard_get_len(void) {
    return atomic_load_explicit(&g_guard_len, memory_order_acquire);
}

/* Async-signal-safe atomic fault recording invoked by Blood `zcg_sigsegv_handler`. */
void zcg_guard_record_fault(
    uint64_t fault_addr,
    uint64_t fault_pc,
    int32_t si_code,
    int32_t is_guard_hit
) {
    atomic_store_explicit(&g_fault_addr, fault_addr, memory_order_release);
    atomic_store_explicit(&g_fault_pc, fault_pc, memory_order_release);
    atomic_store_explicit(&g_fault_si_code, si_code, memory_order_release);
    atomic_fetch_add_explicit(&g_fault_count, 1u, memory_order_acq_rel);
    if (is_guard_hit != 0) {
        atomic_fetch_add_explicit(&g_guard_hit_count, 1u, memory_order_acq_rel);
    }
}

uint64_t zcg_guard_last_fault_addr(void) {
    return atomic_load_explicit(&g_fault_addr, memory_order_acquire);
}

uint64_t zcg_guard_last_fault_pc(void) {
    return atomic_load_explicit(&g_fault_pc, memory_order_acquire);
}

int32_t zcg_guard_last_si_code(void) {
    return atomic_load_explicit(&g_fault_si_code, memory_order_acquire);
}

uint64_t zcg_guard_fault_count(void) {
    return atomic_load_explicit(&g_fault_count, memory_order_acquire);
}

uint64_t zcg_guard_hit_count(void) {
    return atomic_load_explicit(&g_guard_hit_count, memory_order_acquire);
}

void zcg_guard_reset_stats(void) {
    atomic_store_explicit(&g_fault_addr, 0u, memory_order_release);
    atomic_store_explicit(&g_fault_pc, 0u, memory_order_release);
    atomic_store_explicit(&g_fault_si_code, 0, memory_order_release);
    atomic_store_explicit(&g_fault_count, 0u, memory_order_release);
    atomic_store_explicit(&g_guard_hit_count, 0u, memory_order_release);
}

static uint64_t zcg_extract_pc(const void *uctx) {
    if (uctx == NULL) {
        return 0;
    }
    const ucontext_t *uc = (const ucontext_t *)uctx;
#if defined(__x86_64__)
    return (uint64_t)uc->uc_mcontext.gregs[REG_RIP];
#elif defined(__aarch64__)
    return (uint64_t)uc->uc_mcontext.pc;
#else
    (void)uc;
    return 0;
#endif
}

static void zcg_sigsegv_trampoline(int sig, siginfo_t *info, void *uctx) {
    uint64_t fault_addr = info != NULL ? (uint64_t)(uintptr_t)info->si_addr : 0u;
    int32_t si_code = info != NULL ? (int32_t)info->si_code : 0;
    uint64_t fault_pc = zcg_extract_pc(uctx);

    int32_t handled = zcg_sigsegv_handler(fault_addr, fault_pc, si_code);
    if (tl_probe_armed != 0) {
        tl_probe_armed = 0;
        siglongjmp(tl_probe_jmp, handled != 0 ? 2 : 1);
    }

    /* Not a probe recovery: chain to previous handler or restore default. */
    if ((g_prev_sigsegv.sa_flags & SA_SIGINFO) != 0 && g_prev_sigsegv.sa_sigaction != NULL) {
        g_prev_sigsegv.sa_sigaction(sig, info, uctx);
        return;
    }
    if (g_prev_sigsegv.sa_handler != SIG_DFL && g_prev_sigsegv.sa_handler != SIG_IGN
        && g_prev_sigsegv.sa_handler != NULL) {
        g_prev_sigsegv.sa_handler(sig);
        return;
    }
    struct sigaction dfl;
    memset(&dfl, 0, sizeof(dfl));
    dfl.sa_handler = SIG_DFL;
    sigemptyset(&dfl.sa_mask);
    sigaction(SIGSEGV, &dfl, NULL);
}

int32_t zcg_guard_install(void) {
    int32_t expected = 0;
    if (!atomic_compare_exchange_strong_explicit(
            &g_guard_installed, &expected, 1, memory_order_acq_rel, memory_order_acquire)) {
        return 0; /* Already installed. */
    }
    struct sigaction sa;
    memset(&sa, 0, sizeof(sa));
    sa.sa_sigaction = zcg_sigsegv_trampoline;
    sa.sa_flags = SA_SIGINFO;
    sigemptyset(&sa.sa_mask);
    if (sigaction(SIGSEGV, &sa, &g_prev_sigsegv) != 0) {
        int e = errno;
        atomic_store_explicit(&g_guard_installed, 0, memory_order_release);
        return e > 0 ? -(int32_t)e : -EIO;
    }
    return 0;
}

int32_t zcg_guard_uninstall(void) {
    int32_t expected = 1;
    if (!atomic_compare_exchange_strong_explicit(
            &g_guard_installed, &expected, 0, memory_order_acq_rel, memory_order_acquire)) {
        return 0; /* Already uninstalled. */
    }
    if (sigaction(SIGSEGV, &g_prev_sigsegv, NULL) != 0) {
        int e = errno;
        return e > 0 ? -(int32_t)e : -EIO;
    }
    return 0;
}

int32_t zcg_guard_is_installed(void) {
    return atomic_load_explicit(&g_guard_installed, memory_order_acquire);
}

/* Arms a thread-local recovery point and reads one byte from `addr`.
 * Returns:
 *   0 if the read succeeded without faulting (byte stored in `*out_byte`),
 *   1 if SIGSEGV fired outside the registered guard window (fault recorded),
 *   2 if SIGSEGV fired inside the registered guard window (guard hit recorded). */
int32_t zcg_guard_probe_read(uint64_t addr, uint8_t *out_byte) {
    int jmp = sigsetjmp(tl_probe_jmp, 1);
    if (jmp == 0) {
        tl_probe_armed = 1;
        volatile const uint8_t *ptr = (volatile const uint8_t *)(uintptr_t)addr;
        uint8_t value = *ptr;
        tl_probe_armed = 0;
        if (out_byte != NULL) {
            *out_byte = value;
        }
        return 0;
    }
    tl_probe_armed = 0;
    return jmp;
}

/* ============================================================================
 * Hot-text ELF RX-prefix OS helpers
 * ============================================================================ */

static int32_t zcg_neg_errno(void) {
    int e = errno;
    return e > 0 ? -(int32_t)e : -EIO;
}

uint64_t zcg_ht_dladdr_fbase(uint64_t symbol_addr) {
    Dl_info info;
    memset(&info, 0, sizeof(info));
    if (dladdr((const void *)(uintptr_t)symbol_addr, &info) == 0) {
        return 0;
    }
    return (uint64_t)(uintptr_t)info.dli_fbase;
}

int32_t zcg_ht_prctl_set_vma_name(uint64_t addr, uint64_t len, const char *name) {
    if (prctl(
            PR_SET_VMA,
            (unsigned long)PR_SET_VMA_ANON_NAME,
            (unsigned long)addr,
            (unsigned long)len,
            (unsigned long)(uintptr_t)name) != 0) {
        return zcg_neg_errno();
    }
    return 0;
}

int32_t zcg_ht_madvise_collapse(uint64_t addr, uint64_t len) {
    if (madvise((void *)(uintptr_t)addr, (size_t)len, MADV_COLLAPSE) != 0) {
        return zcg_neg_errno();
    }
    return 0;
}

int32_t zcg_ht_madvise_willneed(uint64_t addr, uint64_t len) {
    if (madvise((void *)(uintptr_t)addr, (size_t)len, MADV_WILLNEED) != 0) {
        return zcg_neg_errno();
    }
    return 0;
}

int32_t zcg_ht_pread_exact(int32_t fd, uint64_t dst_addr, uint64_t len, uint64_t offset) {
    uint8_t *dst = (uint8_t *)(uintptr_t)dst_addr;
    uint64_t done = 0;
    while (done < len) {
        ssize_t n = pread(fd, dst + done, (size_t)(len - done), (off_t)(offset + done));
        if (n < 0) {
            if (errno == EINTR) {
                continue;
            }
            return zcg_neg_errno();
        }
        if (n == 0) {
            return -ENODATA;
        }
        done += (uint64_t)n;
    }
    return 0;
}

int32_t zcg_ht_pread_buf(int32_t fd, uint8_t *dst, size_t len, uint64_t offset) {
    return zcg_ht_pread_exact(fd, (uint64_t)(uintptr_t)dst, (uint64_t)len, offset);
}

int32_t zcg_ht_memcmp(uint64_t a_addr, uint64_t b_addr, uint64_t len) {
    if (len == 0u) {
        return 0;
    }
    return memcmp((const void *)(uintptr_t)a_addr, (const void *)(uintptr_t)b_addr, (size_t)len) == 0 ? 0 : 1;
}

static void zcg_fill_stamp(const struct stat *st, ZcgFileStamp *out) {
    out->device = (uint64_t)st->st_dev;
    out->inode = (uint64_t)st->st_ino;
    out->size = (uint64_t)st->st_size;
    out->modified = (int64_t)st->st_mtim.tv_sec;
    out->modified_ns = (int64_t)st->st_mtim.tv_nsec;
    out->changed = (int64_t)st->st_ctim.tv_sec;
    out->changed_ns = (int64_t)st->st_ctim.tv_nsec;
    out->uid = (uint32_t)st->st_uid;
    out->mode = (uint32_t)st->st_mode;
    out->is_regular = S_ISREG(st->st_mode) ? 1u : 0u;
    out->is_dir = S_ISDIR(st->st_mode) ? 1u : 0u;
}

int32_t zcg_ht_stat_fd(int32_t fd, ZcgFileStamp *out) {
    if (out == NULL) {
        return -EINVAL;
    }
    struct stat st;
    if (fstat(fd, &st) != 0) {
        return zcg_neg_errno();
    }
    zcg_fill_stamp(&st, out);
    return 0;
}

int32_t zcg_ht_stat_path(const char *path, int32_t follow_links, ZcgFileStamp *out) {
    if (path == NULL || out == NULL) {
        return -EINVAL;
    }
    struct stat st;
    int rc = follow_links != 0 ? stat(path, &st) : lstat(path, &st);
    if (rc != 0) {
        return zcg_neg_errno();
    }
    zcg_fill_stamp(&st, out);
    return 0;
}

int32_t zcg_ht_open_ro(const char *path, int32_t nofollow_nonblock) {
    if (path == NULL) {
        return -EINVAL;
    }
    int flags = O_RDONLY | O_CLOEXEC;
    if (nofollow_nonblock != 0) {
        flags |= O_NOFOLLOW | O_NONBLOCK;
    }
    int fd = open(path, flags);
    if (fd < 0) {
        return zcg_neg_errno();
    }
    return (int32_t)fd;
}

int32_t zcg_ht_close_fd(int32_t fd) {
    if (close(fd) != 0) {
        return zcg_neg_errno();
    }
    return 0;
}

uint32_t zcg_ht_geteuid(void) {
    return (uint32_t)geteuid();
}

uint32_t zcg_ht_getpid(void) {
    return (uint32_t)getpid();
}

int32_t zcg_ht_realpath(const char *path, uint8_t *out_buf, size_t out_cap, uint64_t *out_len) {
    if (path == NULL) {
        return -EINVAL;
    }
    char resolved[PATH_MAX];
    if (realpath(path, resolved) == NULL) {
        return zcg_neg_errno();
    }
    zcg_copy_str(resolved, out_buf, out_cap, out_len);
    return 0;
}

int32_t zcg_ht_readlink(const char *path, uint8_t *out_buf, size_t out_cap, uint64_t *out_len) {
    if (path == NULL || out_buf == NULL || out_cap == 0u) {
        return -EINVAL;
    }
    ssize_t n = readlink(path, (char *)out_buf, out_cap);
    if (n < 0) {
        return zcg_neg_errno();
    }
    if (out_len != NULL) {
        *out_len = (uint64_t)n;
    }
    return 0;
}

int32_t zcg_ht_open_create_0600(const char *path) {
    if (path == NULL) {
        return -EINVAL;
    }
    int fd = open(path, O_WRONLY | O_CREAT | O_EXCL | O_CLOEXEC, (mode_t)0600);
    if (fd < 0) {
        return zcg_neg_errno();
    }
    return (int32_t)fd;
}

int32_t zcg_ht_write_all_fd(int32_t fd, const uint8_t *src, size_t len) {
    size_t done = 0;
    while (done < len) {
        ssize_t n = write(fd, src + done, len - done);
        if (n < 0) {
            if (errno == EINTR) {
                continue;
            }
            return zcg_neg_errno();
        }
        done += (size_t)n;
    }
    return 0;
}

int32_t zcg_ht_rename(const char *old_path, const char *new_path) {
    if (old_path == NULL || new_path == NULL) {
        return -EINVAL;
    }
    if (rename(old_path, new_path) != 0) {
        return zcg_neg_errno();
    }
    return 0;
}

int32_t zcg_ht_unlink(const char *path) {
    if (path == NULL) {
        return -EINVAL;
    }
    if (unlink(path) != 0) {
        return zcg_neg_errno();
    }
    return 0;
}
