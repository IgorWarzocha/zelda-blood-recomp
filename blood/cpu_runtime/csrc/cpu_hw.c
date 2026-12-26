// Low-level x86-64 hardware primitives for Blood CPU runtime:
// - Unaligned guest memory loads/stores (8..128-bit)
// - Atomic exclusives, CAS, 128-bit cmpxchg16b / Zen+Intel AVX atomic load, LSE min/max
// - Directed-rounding MXCSR FP evaluation (FPCR.RMode != 0 and FZ flush_tiny boundary)
// - SSE2 fast paths for 4-lane single-precision canonical-NaN rescue and SDOT/UDOT
//
// Semantics follow `cpu/src/{exclusive,fp_arith,fp_int,convert,mem,simd_int}.rs`
// and `lifter/src/runtime/fp_value.rs` (LAS Recomp, MIT, Copyright (c) 2026 Peiikai).

#include <stdatomic.h>
#include <stddef.h>
#include <stdint.h>
#include <string.h>

#if defined(__x86_64__)
#include <cpuid.h>
#include <emmintrin.h>
#include <immintrin.h>
#endif

__attribute__((noreturn)) void zcpu_trap(void) {
    __builtin_trap();
}

// Address inspection helpers for Blood unit tests (dead-stripped by --gc-sections).
uint64_t zcpu_ptr_addr(const void *p) {
    return (uint64_t)(uintptr_t)p;
}

uint64_t zcpu_slice_addr(const void *p, size_t len) {
    (void)len;
    return (uint64_t)(uintptr_t)p;
}

// -----------------------------------------------------------------------------
// Unaligned guest memory loads & stores
// -----------------------------------------------------------------------------

uint8_t zcpu_ld8(uint64_t addr) {
    uint8_t v;
    memcpy(&v, (const void *)(uintptr_t)addr, sizeof(v));
    return v;
}

uint16_t zcpu_ld16(uint64_t addr) {
    uint16_t v;
    memcpy(&v, (const void *)(uintptr_t)addr, sizeof(v));
    return v;
}

uint32_t zcpu_ld32(uint64_t addr) {
    uint32_t v;
    memcpy(&v, (const void *)(uintptr_t)addr, sizeof(v));
    return v;
}

uint64_t zcpu_ld64(uint64_t addr) {
    uint64_t v;
    memcpy(&v, (const void *)(uintptr_t)addr, sizeof(v));
    return v;
}

uint64_t zcpu_ld128(uint64_t addr, uint64_t *out_hi) {
    uint64_t lo, hi;
    memcpy(&lo, (const void *)(uintptr_t)addr, 8);
    memcpy(&hi, (const void *)(uintptr_t)(addr + 8), 8);
    *out_hi = hi;
    return lo;
}

void zcpu_st8(uint64_t addr, uint8_t val) {
    memcpy((void *)(uintptr_t)addr, &val, sizeof(val));
}

void zcpu_st16(uint64_t addr, uint16_t val) {
    memcpy((void *)(uintptr_t)addr, &val, sizeof(val));
}

void zcpu_st32(uint64_t addr, uint32_t val) {
    memcpy((void *)(uintptr_t)addr, &val, sizeof(val));
}

void zcpu_st64(uint64_t addr, uint64_t val) {
    memcpy((void *)(uintptr_t)addr, &val, sizeof(val));
}

void zcpu_st128(uint64_t addr, uint64_t lo, uint64_t hi) {
    memcpy((void *)(uintptr_t)addr, &lo, 8);
    memcpy((void *)(uintptr_t)(addr + 8), &hi, 8);
}

// -----------------------------------------------------------------------------
// Atomic loads, stores, CAS, 128-bit exclusives, and LSE min/max
// -----------------------------------------------------------------------------

uint8_t zcpu_load_acq8(uint64_t addr) {
    return __atomic_load_n((uint8_t *)(uintptr_t)addr, __ATOMIC_ACQUIRE);
}
uint16_t zcpu_load_acq16(uint64_t addr) {
    return __atomic_load_n((uint16_t *)(uintptr_t)addr, __ATOMIC_ACQUIRE);
}
uint32_t zcpu_load_acq32(uint64_t addr) {
    return __atomic_load_n((uint32_t *)(uintptr_t)addr, __ATOMIC_ACQUIRE);
}
uint64_t zcpu_load_acq64(uint64_t addr) {
    return __atomic_load_n((uint64_t *)(uintptr_t)addr, __ATOMIC_ACQUIRE);
}

void zcpu_store_rel8(uint64_t addr, uint8_t val) {
    __atomic_store_n((uint8_t *)(uintptr_t)addr, val, __ATOMIC_RELEASE);
}
void zcpu_store_rel16(uint64_t addr, uint16_t val) {
    __atomic_store_n((uint16_t *)(uintptr_t)addr, val, __ATOMIC_RELEASE);
}
void zcpu_store_rel32(uint64_t addr, uint32_t val) {
    __atomic_store_n((uint32_t *)(uintptr_t)addr, val, __ATOMIC_RELEASE);
}
void zcpu_store_rel64(uint64_t addr, uint64_t val) {
    __atomic_store_n((uint64_t *)(uintptr_t)addr, val, __ATOMIC_RELEASE);
}

uint32_t zcpu_cas8(uint64_t addr, uint8_t *expected, uint8_t desired) {
    return (uint32_t)__atomic_compare_exchange_n(
        (uint8_t *)(uintptr_t)addr, expected, desired, 0, __ATOMIC_SEQ_CST, __ATOMIC_SEQ_CST);
}
uint32_t zcpu_cas16(uint64_t addr, uint16_t *expected, uint16_t desired) {
    return (uint32_t)__atomic_compare_exchange_n(
        (uint16_t *)(uintptr_t)addr, expected, desired, 0, __ATOMIC_SEQ_CST, __ATOMIC_SEQ_CST);
}
uint32_t zcpu_cas32(uint64_t addr, uint32_t *expected, uint32_t desired) {
    return (uint32_t)__atomic_compare_exchange_n(
        (uint32_t *)(uintptr_t)addr, expected, desired, 0, __ATOMIC_SEQ_CST, __ATOMIC_SEQ_CST);
}
uint32_t zcpu_cas64(uint64_t addr, uint64_t *expected, uint64_t desired) {
    return (uint32_t)__atomic_compare_exchange_n(
        (uint64_t *)(uintptr_t)addr, expected, desired, 0, __ATOMIC_SEQ_CST, __ATOMIC_SEQ_CST);
}

uint32_t zcpu_cas128(
    uint64_t addr, uint64_t *exp_lo, uint64_t *exp_hi, uint64_t new_lo, uint64_t new_hi) {
#if defined(__x86_64__)
    uint64_t lo = *exp_lo;
    uint64_t hi = *exp_hi;
    uint64_t ok = new_lo;
    __asm__ __volatile__(
        "xchgq %%rbx, %[nlo]\n\t"
        "lock cmpxchg16b (%[ptr])\n\t"
        "xchgq %%rbx, %[nlo]\n\t"
        "sete %%sil\n\t"
        "movzbq %%sil, %[nlo]"
        : "+a"(lo), "+d"(hi), [nlo] "+S"(ok)
        : [ptr] "D"(addr), "c"(new_hi)
        : "cc", "memory");
    *exp_lo = lo;
    *exp_hi = hi;
    return (uint32_t)ok;
#else
    uint64_t cur_lo, cur_hi;
    memcpy(&cur_lo, (const void *)(uintptr_t)addr, 8);
    memcpy(&cur_hi, (const void *)(uintptr_t)(addr + 8), 8);
    if (cur_lo == *exp_lo && cur_hi == *exp_hi) {
        memcpy((void *)(uintptr_t)addr, &new_lo, 8);
        memcpy((void *)(uintptr_t)(addr + 8), &new_hi, 8);
        return 1;
    }
    *exp_lo = cur_lo;
    *exp_hi = cur_hi;
    return 0;
#endif
}

#if defined(__x86_64__)
static _Atomic uint8_t zcpu_avx_load128_mode = 0;

static uint32_t zcpu_supports_atomic_load128(void) {
    unsigned int eax = 0, ebx = 0, ecx = 0, edx = 0;
    if (!__get_cpuid(0, &eax, &ebx, &ecx, &edx)) {
        return 0;
    }
    char vendor[12];
    memcpy(vendor + 0, &ebx, 4);
    memcpy(vendor + 4, &edx, 4);
    memcpy(vendor + 8, &ecx, 4);

    unsigned int f_eax = 0, f_ebx = 0, f_ecx = 0, f_edx = 0;
    if (!__get_cpuid(1, &f_eax, &f_ebx, &f_ecx, &f_edx)) {
        return 0;
    }
    if ((f_ecx & ((1u << 27) | (1u << 28))) != ((1u << 27) | (1u << 28))) {
        return 0;
    }
    if (memcmp(vendor, "GenuineIntel", 12) == 0) {
        return 1;
    }
    if (memcmp(vendor, "AuthenticAMD", 12) == 0 || memcmp(vendor, "HygonGenuine", 12) == 0) {
        unsigned int base = (f_eax >> 8) & 0xfu;
        unsigned int ext = (f_eax >> 20) & 0xffu;
        return (base + ext) >= 0x17u ? 1u : 0u;
    }
    return 0;
}

static uint32_t zcpu_atomic_load128_available(void) {
    uint8_t mode = atomic_load_explicit(&zcpu_avx_load128_mode, memory_order_relaxed);
    if (mode == 1) return 1;
    if (mode == 2) return 0;
    uint32_t avail = zcpu_supports_atomic_load128();
    atomic_store_explicit(&zcpu_avx_load128_mode, avail ? 1 : 2, memory_order_relaxed);
    return avail;
}

__attribute__((noinline, target("avx,sse2")))
static uint64_t zcpu_load128_avx(uint64_t addr, uint64_t *out_hi) {
    __m128i v;
    __asm__ __volatile__(
        "vmovdqa (%[ptr]), %[v]"
        : [v] "=x"(v)
        : [ptr] "r"(addr)
        : "memory");
    uint64_t lo, hi;
    memcpy(&lo, (const char *)&v, 8);
    memcpy(&hi, (const char *)&v + 8, 8);
    *out_hi = hi;
    return lo;
}
#endif

uint64_t zcpu_load128(uint64_t addr, uint64_t *out_hi) {
#if defined(__x86_64__)
    if ((addr & 15u) == 0 && zcpu_atomic_load128_available()) {
        return zcpu_load128_avx(addr, out_hi);
    }
    uint64_t lo = 0, hi = 0;
    (void)zcpu_cas128(addr, &lo, &hi, 0, 0);
    *out_hi = hi;
    return lo;
#else
    return zcpu_ld128(addr, out_hi);
#endif
}

#define DEFINE_MINMAX(BITS, UTY, STY)                                                      \
    UTY zcpu_atomic_smax##BITS(uint64_t addr, UTY val) {                                   \
        UTY old = __atomic_load_n((UTY *)(uintptr_t)addr, __ATOMIC_RELAXED);               \
        for (;;) {                                                                         \
            UTY next = ((STY)old > (STY)val) ? old : val;                                  \
            if (__atomic_compare_exchange_n((UTY *)(uintptr_t)addr, &old, next, 1,         \
                    __ATOMIC_SEQ_CST, __ATOMIC_RELAXED))                                   \
                return old;                                                                \
        }                                                                                  \
    }                                                                                      \
    UTY zcpu_atomic_smin##BITS(uint64_t addr, UTY val) {                                   \
        UTY old = __atomic_load_n((UTY *)(uintptr_t)addr, __ATOMIC_RELAXED);               \
        for (;;) {                                                                         \
            UTY next = ((STY)old < (STY)val) ? old : val;                                  \
            if (__atomic_compare_exchange_n((UTY *)(uintptr_t)addr, &old, next, 1,         \
                    __ATOMIC_SEQ_CST, __ATOMIC_RELAXED))                                   \
                return old;                                                                \
        }                                                                                  \
    }                                                                                      \
    UTY zcpu_atomic_umax##BITS(uint64_t addr, UTY val) {                                   \
        UTY old = __atomic_load_n((UTY *)(uintptr_t)addr, __ATOMIC_RELAXED);               \
        for (;;) {                                                                         \
            UTY next = (old > val) ? old : val;                                            \
            if (__atomic_compare_exchange_n((UTY *)(uintptr_t)addr, &old, next, 1,         \
                    __ATOMIC_SEQ_CST, __ATOMIC_RELAXED))                                   \
                return old;                                                                \
        }                                                                                  \
    }                                                                                      \
    UTY zcpu_atomic_umin##BITS(uint64_t addr, UTY val) {                                   \
        UTY old = __atomic_load_n((UTY *)(uintptr_t)addr, __ATOMIC_RELAXED);               \
        for (;;) {                                                                         \
            UTY next = (old < val) ? old : val;                                            \
            if (__atomic_compare_exchange_n((UTY *)(uintptr_t)addr, &old, next, 1,         \
                    __ATOMIC_SEQ_CST, __ATOMIC_RELAXED))                                   \
                return old;                                                                \
        }                                                                                  \
    }

DEFINE_MINMAX(8, uint8_t, int8_t)
DEFINE_MINMAX(16, uint16_t, int16_t)
DEFINE_MINMAX(32, uint32_t, int32_t)
DEFINE_MINMAX(64, uint64_t, int64_t)

// -----------------------------------------------------------------------------
// Directed-rounding MXCSR FP helpers (strict inline SSE/FMA, zero libm calls)
// -----------------------------------------------------------------------------

#if defined(__x86_64__)
static inline uint32_t zcpu_rc_bits(uint32_t rmode) {
    switch (rmode & 3u) {
        case 0: return 0x0000u;
        case 1: return 0x4000u; // +inf
        case 2: return 0x2000u; // -inf
        default: return 0x6000u; // toward zero
    }
}

static inline uint32_t zcpu_stmxcsr(void) {
    uint32_t v = 0;
    __asm__ __volatile__("stmxcsr %0" : "=m"(v));
    return v;
}

static inline void zcpu_ldmxcsr(uint32_t v) {
    __asm__ __volatile__("ldmxcsr %0" :: "m"(v) : "memory");
}

static inline uint32_t zcpu_enter_rm(uint32_t rmode) {
    uint32_t old = zcpu_stmxcsr();
    uint32_t next = (old & ~0x6000u) | zcpu_rc_bits(rmode);
    if (next != old) {
        zcpu_ldmxcsr(next);
    }
    return old;
}

static inline void zcpu_leave_rm(uint32_t old) {
    uint32_t cur = zcpu_stmxcsr();
    uint32_t restored = (cur & ~0x6000u) | (old & 0x6000u);
    if (restored != cur) {
        zcpu_ldmxcsr(restored);
    }
}

static inline float zcpu_add_ss(float a, float b) {
    __asm__ __volatile__("addss %1, %0" : "+x"(a) : "x"(b) : "memory");
    return a;
}
static inline float zcpu_sub_ss(float a, float b) {
    __asm__ __volatile__("subss %1, %0" : "+x"(a) : "x"(b) : "memory");
    return a;
}
static inline float zcpu_mul_ss(float a, float b) {
    __asm__ __volatile__("mulss %1, %0" : "+x"(a) : "x"(b) : "memory");
    return a;
}
static inline float zcpu_div_ss(float a, float b) {
    __asm__ __volatile__("divss %1, %0" : "+x"(a) : "x"(b) : "memory");
    return a;
}
static inline float zcpu_sqrt_ss(float a) {
    float r;
    __asm__ __volatile__("sqrtss %1, %0" : "=x"(r) : "x"(a) : "memory");
    return r;
}
__attribute__((target("fma")))
static inline float zcpu_fma_ss(float a, float b, float c) {
    __asm__ __volatile__("vfmadd213ss %2, %1, %0" : "+x"(a) : "x"(b), "x"(c) : "memory");
    return a;
}

static inline double zcpu_add_sd(double a, double b) {
    __asm__ __volatile__("addsd %1, %0" : "+x"(a) : "x"(b) : "memory");
    return a;
}
static inline double zcpu_sub_sd(double a, double b) {
    __asm__ __volatile__("subsd %1, %0" : "+x"(a) : "x"(b) : "memory");
    return a;
}
static inline double zcpu_mul_sd(double a, double b) {
    __asm__ __volatile__("mulsd %1, %0" : "+x"(a) : "x"(b) : "memory");
    return a;
}
static inline double zcpu_div_sd(double a, double b) {
    __asm__ __volatile__("divsd %1, %0" : "+x"(a) : "x"(b) : "memory");
    return a;
}
static inline double zcpu_sqrt_sd(double a) {
    double r;
    __asm__ __volatile__("sqrtsd %1, %0" : "=x"(r) : "x"(a) : "memory");
    return r;
}
__attribute__((target("fma")))
static inline double zcpu_fma_sd(double a, double b, double c) {
    __asm__ __volatile__("vfmadd213sd %2, %1, %0" : "+x"(a) : "x"(b), "x"(c) : "memory");
    return a;
}
#endif

static inline float zcpu_neg_f32(float x) {
    uint32_t b;
    memcpy(&b, &x, 4);
    b ^= 0x80000000u;
    memcpy(&x, &b, 4);
    return x;
}

static inline float zcpu_abs_f32(float x) {
    uint32_t b;
    memcpy(&b, &x, 4);
    b &= 0x7fffffffu;
    memcpy(&x, &b, 4);
    return x;
}

static inline double zcpu_neg_f64(double x) {
    uint64_t b;
    memcpy(&b, &x, 8);
    b ^= 0x8000000000000000ull;
    memcpy(&x, &b, 8);
    return x;
}

static inline double zcpu_abs_f64(double x) {
    uint64_t b;
    memcpy(&b, &x, 8);
    b &= 0x7fffffffffffffffull;
    memcpy(&x, &b, 8);
    return x;
}

__attribute__((target("fma")))
float zcpu_fop_rm_s(uint32_t rmode, int32_t op, float a, float b, float d, uint32_t careful_rsqrts) {
#if defined(__x86_64__)
    uint32_t old = zcpu_enter_rm(rmode);
    float res = a;
    switch (op) {
        case 0: res = zcpu_add_ss(a, b); break;
        case 1: res = zcpu_sub_ss(a, b); break;
        case 2:
        case 3: res = zcpu_mul_ss(a, b); break;
        case 4: res = zcpu_neg_f32(zcpu_mul_ss(a, b)); break;
        case 5: res = zcpu_div_ss(a, b); break;
        case 6: res = zcpu_abs_f32(zcpu_sub_ss(a, b)); break;
        case 7: res = zcpu_sqrt_ss(a); break;
        case 8: res = zcpu_fma_ss(b, d, a); break;
        case 9: res = zcpu_fma_ss(a, b, 2.0f); break;
        case 10: {
            if (careful_rsqrts) {
                uint32_t tb = 0x01000000u;
                float threshold;
                memcpy(&threshold, &tb, 4);
                if (zcpu_abs_f32(a) >= threshold) {
                    res = zcpu_fma_ss(zcpu_mul_ss(a, 0.5f), b, 1.5f);
                } else if (zcpu_abs_f32(b) >= threshold) {
                    res = zcpu_fma_ss(a, zcpu_mul_ss(b, 0.5f), 1.5f);
                } else {
                    res = zcpu_mul_ss(zcpu_fma_ss(a, b, 3.0f), 0.5f);
                }
            } else {
                res = zcpu_mul_ss(zcpu_fma_ss(a, b, 3.0f), 0.5f);
            }
            break;
        }
        default: break;
    }
    zcpu_leave_rm(old);
    return res;
#else
    (void)rmode; (void)op; (void)b; (void)d; (void)careful_rsqrts;
    return a;
#endif
}

__attribute__((target("fma")))
double zcpu_fop_rm_d(uint32_t rmode, int32_t op, double a, double b, double d, uint32_t careful_rsqrts) {
#if defined(__x86_64__)
    uint32_t old = zcpu_enter_rm(rmode);
    double res = a;
    switch (op) {
        case 0: res = zcpu_add_sd(a, b); break;
        case 1: res = zcpu_sub_sd(a, b); break;
        case 2:
        case 3: res = zcpu_mul_sd(a, b); break;
        case 4: res = zcpu_neg_f64(zcpu_mul_sd(a, b)); break;
        case 5: res = zcpu_div_sd(a, b); break;
        case 6: res = zcpu_abs_f64(zcpu_sub_sd(a, b)); break;
        case 7: res = zcpu_sqrt_sd(a); break;
        case 8: res = zcpu_fma_sd(b, d, a); break;
        case 9: res = zcpu_fma_sd(a, b, 2.0); break;
        case 10: {
            if (careful_rsqrts) {
                uint64_t tb = 0x0020000000000000ull;
                double threshold;
                memcpy(&threshold, &tb, 8);
                if (zcpu_abs_f64(a) >= threshold) {
                    res = zcpu_fma_sd(zcpu_mul_sd(a, 0.5), b, 1.5);
                } else if (zcpu_abs_f64(b) >= threshold) {
                    res = zcpu_fma_sd(a, zcpu_mul_sd(b, 0.5), 1.5);
                } else {
                    res = zcpu_mul_sd(zcpu_fma_sd(a, b, 3.0), 0.5);
                }
            } else {
                res = zcpu_mul_sd(zcpu_fma_sd(a, b, 3.0), 0.5);
            }
            break;
        }
        default: break;
    }
    zcpu_leave_rm(old);
    return res;
#else
    (void)rmode; (void)op; (void)b; (void)d; (void)careful_rsqrts;
    return a;
#endif
}

float zcpu_d2s_rm(uint32_t rmode, double value) {
#if defined(__x86_64__)
    uint32_t old = zcpu_enter_rm(rmode);
    float res;
    __asm__ __volatile__("cvtsd2ss %1, %0" : "=x"(res) : "x"(value) : "memory");
    zcpu_leave_rm(old);
    return res;
#else
    (void)rmode;
    return (float)value;
#endif
}

float zcpu_fromint_s_rm(uint32_t rmode, uint64_t val, int32_t ib, uint32_t uns) {
#if defined(__x86_64__)
    uint32_t old = zcpu_enter_rm(rmode);
    float res;
    if (uns) {
        if (ib == 32) {
            int64_t v = (int64_t)(uint32_t)val;
            __asm__ __volatile__("cvtsi2ssq %1, %0" : "=x"(res) : "r"(v) : "memory");
        } else if ((val >> 63) == 0) {
            int64_t v = (int64_t)val;
            __asm__ __volatile__("cvtsi2ssq %1, %0" : "=x"(res) : "r"(v) : "memory");
        } else {
            int64_t half = (int64_t)((val >> 1) | (val & 1u));
            __asm__ __volatile__(
                "cvtsi2ssq %1, %0\n\t"
                "addss %0, %0"
                : "=&x"(res) : "r"(half) : "memory");
        }
    } else {
        int64_t v = (ib == 32) ? (int64_t)(int32_t)(uint32_t)val : (int64_t)val;
        __asm__ __volatile__("cvtsi2ssq %1, %0" : "=x"(res) : "r"(v) : "memory");
    }
    zcpu_leave_rm(old);
    return res;
#else
    (void)rmode;
    if (uns) return (ib == 32) ? (float)(uint32_t)val : (float)val;
    return (ib == 32) ? (float)(int32_t)(uint32_t)val : (float)(int64_t)val;
#endif
}

double zcpu_fromint_d_rm(uint32_t rmode, uint64_t val, int32_t ib, uint32_t uns) {
#if defined(__x86_64__)
    uint32_t old = zcpu_enter_rm(rmode);
    double res;
    if (uns) {
        if (ib == 32) {
            int64_t v = (int64_t)(uint32_t)val;
            __asm__ __volatile__("cvtsi2sdq %1, %0" : "=x"(res) : "r"(v) : "memory");
        } else if ((val >> 63) == 0) {
            int64_t v = (int64_t)val;
            __asm__ __volatile__("cvtsi2sdq %1, %0" : "=x"(res) : "r"(v) : "memory");
        } else {
            int64_t half = (int64_t)((val >> 1) | (val & 1u));
            __asm__ __volatile__(
                "cvtsi2sdq %1, %0\n\t"
                "addsd %0, %0"
                : "=&x"(res) : "r"(half) : "memory");
        }
    } else {
        int64_t v = (ib == 32) ? (int64_t)(int32_t)(uint32_t)val : (int64_t)val;
        __asm__ __volatile__("cvtsi2sdq %1, %0" : "=x"(res) : "r"(v) : "memory");
    }
    zcpu_leave_rm(old);
    return res;
#else
    (void)rmode;
    if (uns) return (ib == 32) ? (double)(uint32_t)val : (double)val;
    return (ib == 32) ? (double)(int32_t)(uint32_t)val : (double)(int64_t)val;
#endif
}

// -----------------------------------------------------------------------------
// SSE2 fast paths: 4-lane single canonical-NaN rescue and SDOT/UDOT
// -----------------------------------------------------------------------------

uint32_t zcpu_canonical_nan_4s(
    int32_t op, uint64_t a_lo, uint64_t a_hi, uint64_t b_lo, uint64_t b_hi,
    uint64_t *out_lo, uint64_t *out_hi) {
#if defined(__x86_64__)
    uint64_t a_arr[2] = { a_lo, a_hi };
    uint64_t b_arr[2] = { b_lo, b_hi };
    __m128i a = _mm_loadu_si128((const __m128i *)a_arr);
    __m128i b = _mm_loadu_si128((const __m128i *)b_arr);
    __m128i canonical = _mm_set1_epi32(0x7fc00000);
    __m128i magnitude = _mm_set1_epi32(0x7fffffff);
    __m128i zero_v = _mm_setzero_si128();
    __m128i sub_max = _mm_set1_epi32(0x007fffff);
    __m128i inf_v = _mm_set1_epi32(0x7f800000);

    __m128i nan_a = _mm_cmpeq_epi32(a, canonical);
    __m128i mag_a = _mm_and_si128(a, magnitude);
    __m128i valid_a = _mm_or_si128(
        nan_a,
        _mm_or_si128(
            _mm_cmpeq_epi32(mag_a, zero_v),
            _mm_and_si128(_mm_cmpgt_epi32(mag_a, sub_max), _mm_cmpgt_epi32(inf_v, mag_a))));

    __m128i nan_b = _mm_cmpeq_epi32(b, canonical);
    __m128i mag_b = _mm_and_si128(b, magnitude);
    __m128i valid_b = _mm_or_si128(
        nan_b,
        _mm_or_si128(
            _mm_cmpeq_epi32(mag_b, zero_v),
            _mm_and_si128(_mm_cmpgt_epi32(mag_b, sub_max), _mm_cmpgt_epi32(inf_v, mag_b))));

    __m128i nan = _mm_or_si128(nan_a, nan_b);
    if (_mm_movemask_epi8(nan) == 0 || _mm_movemask_epi8(_mm_and_si128(valid_a, valid_b)) != 0xffff) {
        return 0;
    }

    __m128 af = _mm_castsi128_ps(_mm_andnot_si128(nan, a));
    __m128 bf = _mm_castsi128_ps(_mm_andnot_si128(nan, b));
    __m128i value;
    if (op == 0) {
        value = _mm_castps_si128(_mm_add_ps(af, bf));
    } else if (op == 1) {
        value = _mm_castps_si128(_mm_sub_ps(af, bf));
    } else if (op == 2) {
        value = _mm_castps_si128(_mm_mul_ps(af, bf));
    } else {
        return 0;
    }

    // Reject subnormal results (when MXCSR FTZ is off) or Mul min_normal boundary.
    __m128i mag = _mm_and_si128(value, magnitude);
    __m128i non_zero = _mm_cmpgt_epi32(mag, zero_v);
    __m128i tiny_limit = (op == 2) ? _mm_set1_epi32(0x00800001) : _mm_set1_epi32(0x00800000);
    __m128i tiny = _mm_and_si128(non_zero, _mm_cmpgt_epi32(tiny_limit, mag));
    if (_mm_movemask_epi8(tiny) != 0) {
        return 0;
    }

    __m128i bits = _mm_or_si128(_mm_andnot_si128(nan, value), _mm_and_si128(nan, canonical));
    uint64_t out[2];
    _mm_storeu_si128((__m128i *)out, bits);
    *out_lo = out[0];
    *out_hi = out[1];
    return 1;
#else
    (void)op; (void)a_lo; (void)a_hi; (void)b_lo; (void)b_hi; (void)out_lo; (void)out_hi;
    return 0;
#endif
}

void zcpu_sl_dot_sse2(
    uint32_t uns, int32_t q,
    uint64_t a_lo, uint64_t a_hi, uint64_t b_lo, uint64_t b_hi,
    uint64_t acc_lo, uint64_t acc_hi,
    uint64_t *out_lo, uint64_t *out_hi) {
#if defined(__x86_64__)
    uint64_t aa[2] = { a_lo, a_hi };
    uint64_t bb[2] = { b_lo, b_hi };
    uint64_t cc[2] = { acc_lo, acc_hi };
    __m128i a = _mm_loadu_si128((const __m128i *)aa);
    __m128i b = _mm_loadu_si128((const __m128i *)bb);
    __m128i acc = _mm_loadu_si128((const __m128i *)cc);
    __m128i zero = _mm_setzero_si128();
    __m128i ah = uns ? zero : _mm_cmpgt_epi8(zero, a);
    __m128i bh = uns ? zero : _mm_cmpgt_epi8(zero, b);
    __m128i lo = _mm_madd_epi16(_mm_unpacklo_epi8(a, ah), _mm_unpacklo_epi8(b, bh));
    __m128i hi = q ? _mm_madd_epi16(_mm_unpackhi_epi8(a, ah), _mm_unpackhi_epi8(b, bh)) : zero;
    __m128 even = _mm_shuffle_ps(_mm_castsi128_ps(lo), _mm_castsi128_ps(hi), 0x88);
    __m128 odd = _mm_shuffle_ps(_mm_castsi128_ps(lo), _mm_castsi128_ps(hi), 0xdd);
    __m128i sum = _mm_add_epi32(_mm_add_epi32(_mm_castps_si128(even), _mm_castps_si128(odd)), acc);
    if (q) {
        uint64_t out[2];
        _mm_storeu_si128((__m128i *)out, sum);
        *out_lo = out[0];
        *out_hi = out[1];
    } else {
        *out_lo = (uint64_t)_mm_cvtsi128_si64(sum);
        *out_hi = 0;
    }
#else
    (void)uns; (void)q; (void)a_lo; (void)a_hi; (void)b_lo; (void)b_hi;
    (void)acc_lo; (void)acc_hi; *out_lo = 0; *out_hi = 0;
#endif
}
