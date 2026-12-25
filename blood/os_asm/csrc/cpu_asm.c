#include <stdatomic.h>
#include <stddef.h>
#include <stdint.h>
#include <string.h>

#if defined(__x86_64__) || defined(_M_X64)
#include <cpuid.h>
#endif

// Minimal x86-64 machine-ABI boundary for the Blood Zelda runtime.
// Matches cpu/src/exclusive.rs, cpu/src/fp_arith.rs, compiled-guest/bridge/src/fp.rs,
// and memory/src/host/cpu_io.rs.

uint64_t zasm_bytes_addr(const uint8_t *ptr, size_t len) {
    (void)len;
    return (uint64_t)(uintptr_t)ptr;
}

uint32_t zasm_cas128(
    uint64_t addr,
    uint64_t exp_lo,
    uint64_t exp_hi,
    uint64_t new_lo,
    uint64_t new_hi,
    uint64_t *obs_lo,
    uint64_t *obs_hi
) {
#if defined(__x86_64__) || defined(_M_X64)
    uint64_t lo = exp_lo;
    uint64_t hi = exp_hi;
    uint64_t nlo = new_lo;
    uint64_t nhi = new_hi;
    // Preserve rbx without touching rsp/red-zone: register-register xchgq leaves
    // all EFLAGS (including ZF from cmpxchg16b) unmodified.
    __asm__ __volatile__(
        "xchgq %%rbx, %[nlo]\n\t"
        "lock cmpxchg16b (%[ptr])\n\t"
        "xchgq %%rbx, %[nlo]\n\t"
        "sete %%cl\n\t"
        "movzbl %%cl, %%ecx"
        : "+a"(lo), "+d"(hi), [nlo] "+S"(nlo), "+c"(nhi)
        : [ptr] "D"(addr)
        : "cc", "memory"
    );
    if (obs_lo != NULL) {
        *obs_lo = lo;
    }
    if (obs_hi != NULL) {
        *obs_hi = hi;
    }
    return (uint32_t)nhi;
#else
    uint64_t cur[2];
    memcpy(cur, (const void *)(uintptr_t)addr, sizeof(cur));
    if (cur[0] == exp_lo && cur[1] == exp_hi) {
        uint64_t next[2] = {new_lo, new_hi};
        memcpy((void *)(uintptr_t)addr, next, sizeof(next));
        if (obs_lo != NULL) {
            *obs_lo = exp_lo;
        }
        if (obs_hi != NULL) {
            *obs_hi = exp_hi;
        }
        return 1u;
    }
    if (obs_lo != NULL) {
        *obs_lo = cur[0];
    }
    if (obs_hi != NULL) {
        *obs_hi = cur[1];
    }
    return 0u;
#endif
}

#if defined(__x86_64__) || defined(_M_X64)
static _Atomic uint8_t zasm_avx_load128_mode = 0;

static uint32_t zasm_detect_atomic_load128(void) {
    unsigned int max_leaf = 0;
    unsigned int ebx = 0;
    unsigned int ecx = 0;
    unsigned int edx = 0;
    __cpuid(0, max_leaf, ebx, ecx, edx);
    if (max_leaf < 1u) {
        return 0u;
    }

    char vendor[12];
    memcpy(vendor + 0, &ebx, 4);
    memcpy(vendor + 4, &edx, 4);
    memcpy(vendor + 8, &ecx, 4);

    int vendor_ok = 0;
    int check_amd_family = 0;
    if (memcmp(vendor, "GenuineIntel", 12) == 0) {
        vendor_ok = 1;
    } else if (memcmp(vendor, "AuthenticAMD", 12) == 0 ||
               memcmp(vendor, "HygonGenuine", 12) == 0) {
        vendor_ok = 1;
        check_amd_family = 1;
    }
    if (!vendor_ok) {
        return 0u;
    }

    unsigned int eax1 = 0;
    unsigned int ebx1 = 0;
    unsigned int ecx1 = 0;
    unsigned int edx1 = 0;
    __cpuid(1, eax1, ebx1, ecx1, edx1);

    // Require both OSXSAVE (bit 27) and AVX (bit 28).
    const unsigned int avx_mask = (1u << 27) | (1u << 28);
    if ((ecx1 & avx_mask) != avx_mask) {
        return 0u;
    }

    // Verify OS saves XMM (bit 1) and YMM (bit 2) state in XCR0.
    uint32_t xcr0_lo = 0;
    uint32_t xcr0_hi = 0;
    __asm__ __volatile__("xgetbv" : "=a"(xcr0_lo), "=d"(xcr0_hi) : "c"(0u));
    (void)xcr0_hi;
    if ((xcr0_lo & 0x6u) != 0x6u) {
        return 0u;
    }

    if (check_amd_family) {
        uint32_t base = (eax1 >> 8) & 0xfu;
        uint32_t ext = (eax1 >> 20) & 0xffu;
        uint32_t family = (base == 0xfu) ? (base + ext) : base;
        if (family < 0x17u) {
            return 0u;
        }
    }
    return 1u;
}

static __attribute__((target("avx,sse2"), noinline)) void zasm_load128_avx(
    uint64_t addr,
    uint64_t *out_lo,
    uint64_t *out_hi
) {
    uint64_t lo = 0;
    uint64_t hi = 0;
    // Inline vmovdqa preserves the single-copy 128-bit load instruction guarantee.
    __asm__ __volatile__(
        "vmovdqa (%[ptr]), %%xmm0\n\t"
        "vmovq %%xmm0, %[lo]\n\t"
        "vpextrq $1, %%xmm0, %[hi]"
        : [lo] "=r"(lo), [hi] "=r"(hi)
        : [ptr] "r"(addr)
        : "xmm0", "memory"
    );
    if (out_lo != NULL) {
        *out_lo = lo;
    }
    if (out_hi != NULL) {
        *out_hi = hi;
    }
}
#endif

uint32_t zasm_has_atomic_load128(void) {
#if defined(__x86_64__) || defined(_M_X64)
    uint8_t mode = atomic_load_explicit(&zasm_avx_load128_mode, memory_order_relaxed);
    if (mode == 1u) {
        return 1u;
    }
    if (mode == 2u) {
        return 0u;
    }
    uint32_t available = zasm_detect_atomic_load128();
    atomic_store_explicit(&zasm_avx_load128_mode, available ? 1u : 2u, memory_order_relaxed);
    return available;
#else
    return 0u;
#endif
}

void zasm_load128(uint64_t addr, uint64_t *out_lo, uint64_t *out_hi) {
#if defined(__x86_64__) || defined(_M_X64)
    if ((addr & 15u) == 0u && zasm_has_atomic_load128() != 0u) {
        zasm_load128_avx(addr, out_lo, out_hi);
        return;
    }
    (void)zasm_cas128(addr, 0u, 0u, 0u, 0u, out_lo, out_hi);
#else
    uint64_t cur[2];
    memcpy(cur, (const void *)(uintptr_t)addr, sizeof(cur));
    if (out_lo != NULL) {
        *out_lo = cur[0];
    }
    if (out_hi != NULL) {
        *out_hi = cur[1];
    }
#endif
}

uint32_t zasm_atomic_add32(uint64_t addr, uint32_t value) {
    return __atomic_fetch_add((uint32_t *)(uintptr_t)addr, value, __ATOMIC_ACQ_REL);
}

uint32_t zasm_read_mxcsr(void) {
#if defined(__x86_64__) || defined(_M_X64)
    uint32_t val = 0;
    __asm__ __volatile__("stmxcsr %0" : "=m"(val) :: "memory");
    return val;
#else
    return 0u;
#endif
}

void zasm_write_mxcsr(uint32_t val) {
#if defined(__x86_64__) || defined(_M_X64)
    __asm__ __volatile__("ldmxcsr %0" :: "m"(val) : "memory");
#else
    (void)val;
#endif
}

void zasm_sync_mxcsr_fpcr(uint64_t fpcr) {
#if defined(__x86_64__) || defined(_M_X64)
    uint32_t cur = zasm_read_mxcsr();
    uint32_t flush = ((fpcr & (1ULL << 24)) != 0ULL) ? 0x8040u : 0u;
    uint32_t wanted = (cur & ~0x8040u) | flush;
    if (wanted != cur) {
        zasm_write_mxcsr(wanted);
    }
#else
    (void)fpcr;
#endif
}

static uint32_t zasm_rc_bits(uint32_t rmode) {
    // AArch64 FPCR.RMode (0=RN, 1=RP/+inf, 2=RM/-inf, 3=RZ/trunc) -> x86 MXCSR RC bits.
    switch (rmode & 3u) {
        case 0u: return 0x0000u;
        case 1u: return 0x4000u;
        case 2u: return 0x2000u;
        default: return 0x6000u;
    }
}

uint32_t zasm_set_mxcsr_rounding(uint32_t rmode) {
#if defined(__x86_64__) || defined(_M_X64)
    uint32_t old = zasm_read_mxcsr();
    uint32_t next = (old & ~0x6000u) | zasm_rc_bits(rmode);
    if (next != old) {
        zasm_write_mxcsr(next);
    }
    return old;
#else
    (void)rmode;
    return 0u;
#endif
}

void zasm_atomic_read_bytes(uint64_t src, uint8_t *dst, size_t len) {
    if (len == 0u) {
        return;
    }
    if (len == 1u) {
        dst[0] = atomic_load_explicit((_Atomic uint8_t *)(uintptr_t)src, memory_order_relaxed);
        return;
    }
    if (len == 2u && (src & 1u) == 0u) {
        uint16_t v = atomic_load_explicit((_Atomic uint16_t *)(uintptr_t)src, memory_order_relaxed);
        memcpy(dst, &v, sizeof(v));
        return;
    }
    if (len == 4u && (src & 3u) == 0u) {
        uint32_t v = atomic_load_explicit((_Atomic uint32_t *)(uintptr_t)src, memory_order_relaxed);
        memcpy(dst, &v, sizeof(v));
        return;
    }
    if (len == 8u && (src & 7u) == 0u) {
        uint64_t v = atomic_load_explicit((_Atomic uint64_t *)(uintptr_t)src, memory_order_relaxed);
        memcpy(dst, &v, sizeof(v));
        return;
    }

    while (len > 0u && (src & 7u) != 0u) {
        *dst = atomic_load_explicit((_Atomic uint8_t *)(uintptr_t)src, memory_order_relaxed);
        src += 1u;
        dst += 1u;
        len -= 1u;
    }
    while (len >= 8u) {
        uint64_t v = atomic_load_explicit((_Atomic uint64_t *)(uintptr_t)src, memory_order_relaxed);
        memcpy(dst, &v, sizeof(v));
        src += 8u;
        dst += 8u;
        len -= 8u;
    }
    while (len > 0u) {
        *dst = atomic_load_explicit((_Atomic uint8_t *)(uintptr_t)src, memory_order_relaxed);
        src += 1u;
        dst += 1u;
        len -= 1u;
    }
}

void zasm_atomic_write_bytes(uint64_t dst, const uint8_t *src, size_t len) {
    if (len == 0u) {
        return;
    }
    if (len == 1u) {
        atomic_store_explicit((_Atomic uint8_t *)(uintptr_t)dst, src[0], memory_order_relaxed);
        return;
    }
    if (len == 2u && (dst & 1u) == 0u) {
        uint16_t v = 0;
        memcpy(&v, src, sizeof(v));
        atomic_store_explicit((_Atomic uint16_t *)(uintptr_t)dst, v, memory_order_relaxed);
        return;
    }
    if (len == 4u && (dst & 3u) == 0u) {
        uint32_t v = 0;
        memcpy(&v, src, sizeof(v));
        atomic_store_explicit((_Atomic uint32_t *)(uintptr_t)dst, v, memory_order_relaxed);
        return;
    }
    if (len == 8u && (dst & 7u) == 0u) {
        uint64_t v = 0;
        memcpy(&v, src, sizeof(v));
        atomic_store_explicit((_Atomic uint64_t *)(uintptr_t)dst, v, memory_order_relaxed);
        return;
    }

    while (len > 0u && (dst & 7u) != 0u) {
        atomic_store_explicit((_Atomic uint8_t *)(uintptr_t)dst, *src, memory_order_relaxed);
        dst += 1u;
        src += 1u;
        len -= 1u;
    }
    while (len >= 8u) {
        uint64_t v = 0;
        memcpy(&v, src, sizeof(v));
        atomic_store_explicit((_Atomic uint64_t *)(uintptr_t)dst, v, memory_order_relaxed);
        dst += 8u;
        src += 8u;
        len -= 8u;
    }
    while (len > 0u) {
        atomic_store_explicit((_Atomic uint8_t *)(uintptr_t)dst, *src, memory_order_relaxed);
        dst += 1u;
        src += 1u;
        len -= 1u;
    }
}
