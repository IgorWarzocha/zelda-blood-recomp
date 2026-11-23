// Adapted from LAS Recomp runtime/simd.h @ da35b83 (MIT, Copyright (c) 2026 Peiikai).
// Portable C lowering of AArch64 FP / AdvSIMD / crypto / CRC32 (recomp/simd_c.py emits calls with constant
// fields; everything is always_inline so the size/lane/op switches fold at -O1).
// Semantics follow the ARM pseudocode, not the host: NaN propagation (first signalling NaN quietened, then
// first quiet NaN), FPCR.DN default NaN, FPCR.FZ flushing (inputs and pre-rounding-tiny results), FPCR.RMode
// for arithmetic / conversions / FRINTX/I, saturating FP->int conversions, fused multiply-add, ARM estimate
// tables. Not modelled: FPSR cumulative exception bits and QC, FPCR trap enables, FP16 arithmetic (ARMv8.2).
// FPCR.AHP is honoured by the half-precision conversions. Host assumptions: IEEE binary32/64, MXCSR in
// round-to-nearest outside the slow paths, with FTZ|DAZ equal to FPCR.FZ (cpu.h rt_fpcr_sync keeps it so); fma must be
// correctly rounded (build x86 with -mfma).
#pragma once
#include <fenv.h>
#include <immintrin.h>
#include <math.h>

#include "cpu.h"
#include "fp_lane_probe.h"

typedef __uint128_t u128;
#define SI static inline __attribute__((always_inline))
#define SN static __attribute__((noinline))
#define SIMD_CAT2(a, b) a##_##b
#define SIMD_CAT(a, b) SIMD_CAT2(a, b)

#define SIMD_VT(name, T) typedef T name __attribute__((vector_size(16), may_alias));
SIMD_VT(vu8, uint8_t) SIMD_VT(vs8, int8_t) SIMD_VT(vu16, uint16_t) SIMD_VT(vs16, int16_t)
SIMD_VT(vu32, uint32_t) SIMD_VT(vs32, int32_t) SIMD_VT(vu64, uint64_t) SIMD_VT(vs64, int64_t)
SIMD_VT(vf32, float) SIMD_VT(vf64, double)
typedef uint16_t __attribute__((may_alias)) sa16;
typedef uint32_t __attribute__((may_alias)) sa32;
typedef uint64_t __attribute__((may_alias)) sa64;
typedef float __attribute__((may_alias)) saf32;
typedef double __attribute__((may_alias)) saf64;
typedef u128 __attribute__((aligned(1), may_alias)) u128u;

// ---- registers: VREG = whole V register as a vector type; VQ = source with the upper half cleared when
// Q=0; VW = write, zeroing the upper half when Q=0. Scalar views of lane 0: VS8..VS64, VSF32/VSF64.
#define VREG(T, n) (*(T *)&c->v[n])
#define VQ(T, Q, n) ((T)((Q) ? c->v[n] : (u128)(uint64_t)c->v[n]))
#define VW(T, Q, d, e) do { T _w = (e); c->v[d] = (Q) ? (u128)_w : (u128)(uint64_t)(u128)_w; } while (0)
#define VS8(n) (*(uint8_t *)&c->v[n])
#define VS16(n) (*(sa16 *)&c->v[n])
#define VS32(n) (*(sa32 *)&c->v[n])
#define VS64(n) (*(sa64 *)&c->v[n])
#define VSF32(n) (*(saf32 *)&c->v[n])
#define VSF64(n) (*(saf64 *)&c->v[n])
#define VHI64(n) (((sa64 *)&c->v[n])[1])
#define LD128(a) (*(const u128u *)(uintptr_t)(a))
#define ST128(a, v) (*(u128u *)(uintptr_t)(a) = (u128)(v))
#define SHUF __builtin_shufflevector
#define CVT __builtin_convertvector

#define FPCR_AHP (1u << 26)
#define FPCR_DN (1u << 25)
#define FPCR_FZ (1u << 24)
#define FPCR_RM (3u << 22)

enum { FOP_ADD, FOP_SUB, FOP_MUL, FOP_MULX, FOP_NMUL, FOP_DIV, FOP_ABD, FOP_SQRT, FOP_MADD, FOP_RECPS, FOP_RSQRTS,
       FOP_MAX, FOP_MIN, FOP_MAXNM, FOP_MINNM, FOP_COUNT };

static const uint8_t simd_recip_tab[256] = {
    255, 253, 251, 249, 247, 245, 243, 241, 240, 238, 236, 234, 232, 230, 229, 227,
    225, 223, 221, 220, 218, 216, 215, 213, 211, 210, 208, 206, 205, 203, 201, 200,
    198, 197, 195, 194, 192, 191, 189, 188, 186, 185, 183, 182, 180, 179, 177, 176,
    174, 173, 172, 170, 169, 167, 166, 165, 163, 162, 161, 159, 158, 157, 156, 154,
    153, 152, 150, 149, 148, 147, 145, 144, 143, 142, 141, 139, 138, 137, 136, 135,
    134, 132, 131, 130, 129, 128, 127, 126, 124, 123, 122, 121, 120, 119, 118, 117,
    116, 115, 114, 113, 112, 111, 110, 109, 108, 107, 106, 105, 104, 103, 102, 101,
    100, 99, 98, 97, 96, 95, 94, 93, 92, 91, 90, 89, 88, 88, 87, 86,
    85, 84, 83, 82, 81, 81, 80, 79, 78, 77, 76, 75, 75, 74, 73, 72,
    71, 70, 70, 69, 68, 67, 66, 66, 65, 64, 63, 63, 62, 61, 60, 59,
    59, 58, 57, 56, 56, 55, 54, 53, 53, 52, 51, 51, 50, 49, 48, 48,
    47, 46, 46, 45, 44, 44, 43, 42, 42, 41, 40, 40, 39, 38, 38, 37,
    36, 36, 35, 34, 34, 33, 32, 32, 31, 30, 30, 29, 29, 28, 27, 27,
    26, 26, 25, 24, 24, 23, 23, 22, 21, 21, 20, 20, 19, 18, 18, 17,
    17, 16, 16, 15, 15, 14, 13, 13, 12, 12, 11, 11, 10, 10, 9, 9,
    8, 7, 7, 6, 6, 5, 5, 4, 4, 3, 3, 2, 2, 1, 1, 0,
};
static const uint8_t simd_rsqrt_tab[384] = {
    255, 253, 251, 249, 247, 245, 243, 242, 240, 238, 236, 234, 233, 231, 229, 228,
    226, 224, 223, 221, 219, 218, 216, 215, 213, 212, 210, 209, 207, 206, 204, 203,
    201, 200, 198, 197, 196, 194, 193, 192, 190, 189, 188, 186, 185, 184, 183, 181,
    180, 179, 178, 176, 175, 174, 173, 172, 170, 169, 168, 167, 166, 165, 164, 163,
    162, 160, 159, 158, 157, 156, 155, 154, 153, 152, 151, 150, 149, 148, 147, 146,
    145, 144, 143, 142, 141, 140, 140, 139, 138, 137, 136, 135, 134, 133, 132, 131,
    131, 130, 129, 128, 127, 126, 126, 125, 124, 123, 122, 121, 121, 120, 119, 118,
    118, 117, 116, 115, 114, 114, 113, 112, 111, 111, 110, 109, 109, 108, 107, 106,
    105, 105, 104, 104, 103, 103, 101, 101, 100, 100, 99, 99, 97, 97, 96, 96,
    95, 95, 93, 93, 92, 92, 91, 91, 90, 90, 88, 88, 87, 87, 86, 86,
    85, 85, 84, 84, 82, 82, 81, 81, 80, 80, 79, 79, 78, 78, 77, 77,
    76, 76, 75, 75, 74, 74, 72, 72, 71, 71, 70, 70, 69, 69, 68, 68,
    67, 67, 66, 66, 65, 65, 64, 64, 63, 63, 62, 62, 61, 61, 60, 60,
    60, 60, 59, 59, 58, 58, 57, 57, 56, 56, 55, 55, 54, 54, 53, 53,
    52, 52, 51, 51, 51, 51, 50, 50, 49, 49, 48, 48, 47, 47, 46, 46,
    46, 46, 45, 45, 44, 44, 43, 43, 42, 42, 42, 42, 41, 41, 40, 40,
    39, 39, 38, 38, 38, 38, 37, 37, 36, 36, 35, 35, 35, 35, 34, 34,
    33, 33, 33, 33, 32, 32, 31, 31, 30, 30, 30, 30, 29, 29, 28, 28,
    28, 28, 27, 27, 26, 26, 26, 26, 25, 25, 24, 24, 24, 24, 23, 23,
    22, 22, 22, 22, 21, 21, 20, 20, 20, 20, 19, 19, 19, 19, 18, 18,
    17, 17, 17, 17, 16, 16, 16, 16, 15, 15, 14, 14, 14, 14, 13, 13,
    13, 13, 12, 12, 11, 11, 11, 11, 10, 10, 10, 10, 9, 9, 9, 9,
    8, 8, 8, 8, 7, 7, 6, 6, 6, 6, 5, 5, 5, 5, 4, 4,
    4, 4, 3, 3, 3, 3, 2, 2, 2, 2, 1, 1, 1, 1, 0, 0,
};
SI int simd_fe_mode(uint64_t fpcr) {
    static const int m[4] = {FE_TONEAREST, FE_UPWARD, FE_DOWNWARD, FE_TOWARDZERO};
    return m[(fpcr >> 22) & 3];
}

// MXCSR rounding control (bits 13-14) without fesetround's x87 + SSE double write; ldmxcsr only on change.
#define SIMD_RC_MASK 0x6000u
SI unsigned simd_rm_set_rc(unsigned cur, unsigned rc) {
    if ((cur & SIMD_RC_MASK) != rc) _mm_setcsr((cur & ~SIMD_RC_MASK) | rc);
    return cur;
}
// Set MXCSR RC from FPCR.RMode (RN 00, RP 10, RM 01, RZ 11); returns the previous MXCSR.
SI unsigned simd_rm_enter(uint64_t fpcr) {
    static const unsigned rc[4] = {0x0000u, 0x4000u, 0x2000u, 0x6000u};
    return simd_rm_set_rc(_mm_getcsr(), rc[(fpcr >> 22) & 3]);
}
// Force toward-zero.
SI void simd_rm_rz(void) { simd_rm_set_rc(_mm_getcsr(), 0x6000u); }
// Restore the MXCSR saved by simd_rm_enter, only if it changed.
SI void simd_rm_leave(unsigned old) {
    unsigned cur = _mm_getcsr();
    if ((cur & SIMD_RC_MASK) != (old & SIMD_RC_MASK)) _mm_setcsr((cur & ~SIMD_RC_MASK) | (old & SIMD_RC_MASK));
}

// The thread's MXCSR mirrors the guest FPCR.FZ with RC = nearest whenever guest code runs (cpu.h rt_fpcr_sync), so
// plain host FP gives the ARM result unless FPCR.RMode asks for directed rounding, which the slow paths handle.
SI int simd_directed(const Cpu *c) { return __builtin_expect((c->fpcr & FPCR_RM) != 0, 0); }

#define F s
#define T float
#define U uint32_t
#define NB 32
#define EB 8
#define MB 23
#define VT vf32
#define VTU vu32
#define VTS vs32
#define NL 4
#include "simd_fp.h"
#undef F
#undef T
#undef U
#undef NB
#undef EB
#undef MB
#undef VT
#undef VTU
#undef VTS
#undef NL
#define F d
#define T double
#define U uint64_t
#define NB 64
#define EB 11
#define MB 52
#define VT vf64
#define VTU vu64
#define VTS vs64
#define NL 2
#include "simd_fp.h"
#undef F
#undef T
#undef U
#undef NB
#undef EB
#undef MB
#undef VT
#undef VTU
#undef VTS
#undef NL

// ---- precision conversions (FCVT, FCVTL/N, FCVTXN); FZ flushes single/double inputs, never halves
SI double simd_s2d(Cpu *c, float x) {
    uint32_t u = fb_s(fz_s(c, x));
    if (isnan_s(u)) {
        if (c->fpcr & FPCR_DN) return fv_d(0x7ff8000000000000ull);
        return fv_d(((uint64_t)(u >> 31) << 63) | 0x7ff8000000000000ull | ((uint64_t)(u & 0x3fffff) << 29));
    }
    return (double)fv_s(u);
}
SN float simd_d2s_slow(Cpu *c, double x) {
#pragma STDC FENV_ACCESS ON
    unsigned old = simd_rm_enter(c->fpcr);
    volatile double vx = x;
    volatile float r = (float)vx;
    simd_rm_leave(old);
    return r;
}
SI float simd_d2s(Cpu *c, double x) {
    uint64_t u = fb_d(fz_d(c, x));
    if (isnan_d(u)) {
        if (c->fpcr & FPCR_DN) return fv_s(0x7fc00000u);
        return fv_s((uint32_t)(u >> 63) << 31 | 0x7fc00000u | (uint32_t)((u >> 29) & 0x3fffff));
    }
    x = fv_d(u);
    // FZ: tiny before rounding (host FTZ would keep a result rounded up to the smallest normal)
    if ((c->fpcr & FPCR_FZ) && __builtin_fabs(x) < 0x1p-126 && x != 0) return fv_s((uint32_t)(u >> 63) << 31);
    if (__builtin_expect(c->fpcr & FPCR_RM, 0)) return simd_d2s_slow(c, x);
    return (float)x;
}
// round to odd (FCVTXN)
SI float simd_d2s_odd(Cpu *c, double x) {
    uint64_t u = fb_d(fz_d(c, x));
    if (isnan_d(u)) return simd_d2s(c, x);
    x = fv_d(u);
    if ((c->fpcr & FPCR_FZ) && __builtin_fabs(x) < 0x1p-126 && x != 0) return fv_s((uint32_t)(u >> 63) << 31);
    float f = (float)x;
    if ((double)f != x && x == x) {
        uint32_t b = fb_s(f);
        if (__builtin_fabs((double)f) > __builtin_fabs(x)) b--;
        return fv_s(b | 1);
    }
    return f;
}
SI uint64_t simd_rnd_shift(uint64_t m, int sh, int rm, int neg) {
    if (sh >= 64) return (rm == 1 && !neg && m) || (rm == 2 && neg && m);
    uint64_t q = m >> sh, rem = m & ((1ull << sh) - 1), half = 1ull << (sh - 1);
    if (rm == 0) q += rem > half || (rem == half && (q & 1));
    else if (rm == 1) q += rem && !neg;
    else if (rm == 2) q += rem && neg;
    return q;
}
// double (exact image of the single/double source, NaN payload left-aligned) -> half, FPCR rounding
SI uint16_t simd_d2h(Cpu *c, uint64_t u) {
    uint64_t fpcr = c->fpcr;
    int ahp = !!(fpcr & FPCR_AHP), rm = (fpcr >> 22) & 3, neg = (int)(u >> 63);
    uint16_t s = (uint16_t)(neg << 15);
    int e = (int)((u >> 52) & 0x7ff);
    uint64_t f = u & ((1ull << 52) - 1);
    if (e == 0x7ff) {
        if (f) return ahp ? s : (fpcr & FPCR_DN) ? 0x7e00 : (uint16_t)(s | 0x7e00 | (f >> 42));
        return ahp ? (uint16_t)(s | 0x7fff) : (uint16_t)(s | 0x7c00);
    }
    if (!e && !f) return s;
    uint64_t m = e ? f | (1ull << 52) : f;
    int E = e ? e - 1075 : -1074, ue = e ? e - 1023 : -1023;
    uint64_t q;
    int bits;
    if (ue < -14) {
        q = simd_rnd_shift(m, -24 - E, rm, neg);
        bits = (int)q;
    } else {
        q = simd_rnd_shift(m, 42, rm, neg);
        bits = ((ue + 14) << 10) + (int)q;
    }
    if (ahp) return (uint16_t)(s | (bits > 0x7fff ? 0x7fff : bits));
    if (bits >= 0x7c00) {
        int inf = rm == 0 || (rm == 1 && !neg) || (rm == 2 && neg);
        return (uint16_t)(s | (inf ? 0x7c00 : 0x7bff));
    }
    return (uint16_t)(s | bits);
}
SI uint16_t simd_s2h(Cpu *c, float x) {
    uint32_t u = fb_s(fz_s(c, x));
    uint64_t d = isnan_s(u) ? ((uint64_t)(u >> 31) << 63) | 0x7ff0000000000000ull | ((uint64_t)(u & 0x7fffff) << 29)
                            : fb_d((double)fv_s(u));
    return simd_d2h(c, d);
}
SI uint16_t simd_dd2h(Cpu *c, double x) { return simd_d2h(c, fb_d(fz_d(c, x))); }
SI uint64_t simd_h2dbits(Cpu *c, uint16_t h) {
    uint64_t s = (uint64_t)(h >> 15) << 63;
    int e = (h >> 10) & 31, f = h & 0x3ff;
    if (e == 31 && !(c->fpcr & FPCR_AHP)) {
        if (!f) return s | 0x7ff0000000000000ull;
        if (c->fpcr & FPCR_DN) return 0x7ff8000000000000ull;
        return s | 0x7ff8000000000000ull | ((uint64_t)f << 42);
    }
    if (!e) return fb_d((s ? -1.0 : 1.0) * f * 0x1p-24);
    return s | ((uint64_t)(e - 15 + 1023) << 52) | ((uint64_t)f << 42);
}
SI double simd_h2d(Cpu *c, uint16_t h) { return fv_d(simd_h2dbits(c, h)); }
SI float simd_h2s(Cpu *c, uint16_t h) {
    uint64_t d = simd_h2dbits(c, h);
    if (isnan_d(d)) return fv_s((uint32_t)(d >> 63) << 31 | 0x7fc00000u | (uint32_t)((d >> 29) & 0x3fffff));
    return (float)fv_d(d);
}

// ---- scalar FP instructions (FP data processing)
#define FP_SETS(d, x) (c->v[d] = fb_s(x))
#define FP_SETD(d, x) (c->v[d] = fb_d(x))
SI void fp_op_s(Cpu *c, int op, int d, int n, int m) { FP_SETS(d, op_s(c, op, VSF32(n), VSF32(m), 0)); }
SI void fp_op_d(Cpu *c, int op, int d, int n, int m) { FP_SETD(d, op_d(c, op, VSF64(n), VSF64(m), 0)); }
// FMADD family: neg_a / neg_n negate the addend / first factor before the fused op
SI void fp_fma_s(Cpu *c, int na, int nn, int d, int n, int m, int a) {
    float x = VSF32(a), y = VSF32(n);
    if (na) x = neg_s(x);
    if (nn) y = neg_s(y);
    FP_SETS(d, op_s(c, FOP_MADD, x, y, VSF32(m)));
}
SI void fp_fma_d(Cpu *c, int na, int nn, int d, int n, int m, int a) {
    double x = VSF64(a), y = VSF64(n);
    if (na) x = neg_d(x);
    if (nn) y = neg_d(y);
    FP_SETD(d, op_d(c, FOP_MADD, x, y, VSF64(m)));
}

#include "simd_integer.h"

// ---- FP vector helpers: Q selects the active lanes; VW clears the rest of the register.
SI vf32 vsplat_s(vf32 v, int i, int Q) { float x = v[i]; return Q ? (vf32){x, x, x, x} : (vf32){x, x, 0, 0}; }
SI vf64 vsplat_d(vf64 v, int i, int Q) { double x = v[i]; (void)Q; return (vf64){x, x}; }
#define SV_FOP_S(op, Q, d, n, m, a) VW(vf32, Q, d, vop_s(c, op, Q, n, m, a))
#define SV_FOP_D(op, Q, d, n, m, a) VW(vf64, Q, d, vop_d(c, op, Q, n, m, a))
SI vf32 vneg_s(vf32 v) { return (vf32)((vu32)v ^ 0x80000000u); }
SI vf64 vneg_d(vf64 v) { return (vf64)((vu64)v ^ 0x8000000000000000ull); }
SI float pair_s(Cpu *c, int op, float a, float b) { return op_s(c, op, a, b, 0); }
SI double pair_d(Cpu *c, int op, double a, double b) { return op_d(c, op, a, b, 0); }
// FMAXV/FMINV/FMAXNMV/FMINNMV (4S): pairwise tree
SI void sv_fred_s(Cpu *c, int op, int d, int n) {
    vf32 v = VREG(vf32, n);
    c->v[d] = fb_s(pair_s(c, op, pair_s(c, op, v[0], v[1]), pair_s(c, op, v[2], v[3])));
}
// lane-wise FP conversions
SI vu32 vtoint_s(Cpu *c, vf32 v, int rm, int fbits, int uns) {
    vu32 r;
    for (int i = 0; i < 4; i++) r[i] = (uint32_t)toint_s(c, v[i], rm, fbits, 32, uns);
    return r;
}
SI vu64 vtoint_d(Cpu *c, vf64 v, int rm, int fbits, int uns) {
    vu64 r;
    for (int i = 0; i < 2; i++) r[i] = toint_d(c, v[i], rm, fbits, 64, uns);
    return r;
}
SI vf32 vfromint_s(Cpu *c, vu32 v, int fbits, int uns) {
    vf32 r;
    if (!(c->fpcr & FPCR_RM)) {
        r = uns ? CVT(v, vf32) : CVT((vs32)v, vf32);
        if (fbits) r = r / (float)(1ull << (fbits - 1)) / 2.0f;
        return r;
    }
    for (int i = 0; i < 4; i++) r[i] = fromint_s(c, v[i], 32, uns, fbits);
    return r;
}
SI vf64 vfromint_d(Cpu *c, vu64 v, int fbits, int uns) {
    vf64 r;
    for (int i = 0; i < 2; i++) r[i] = fromint_d(c, v[i], 64, uns, fbits);
    return r;
}
SI vf32 vrecpe_s(Cpu *c, vf32 v) { for (int i = 0; i < 4; i++) v[i] = recpe_s(c, v[i]); return v; }
SI vf64 vrecpe_d(Cpu *c, vf64 v) { for (int i = 0; i < 2; i++) v[i] = recpe_d(c, v[i]); return v; }
SI vf32 vrsqrte_s(Cpu *c, vf32 v) { for (int i = 0; i < 4; i++) v[i] = rsqrte_s(c, v[i]); return v; }
SI vf64 vrsqrte_d(Cpu *c, vf64 v) { for (int i = 0; i < 2; i++) v[i] = rsqrte_d(c, v[i]); return v; }

// FCVTL/FCVTL2 (h->s, s->d), FCVTN/FCVTN2 (s->h, d->s), FCVTXN/FCVTXN2
SI void sv_fcvtl(Cpu *c, int sz, int part, int d, int n) {
    u128 a = c->v[n], r = 0;
    if (sz == 0) {
        vf32 o;
        for (int i = 0; i < 4; i++) o[i] = simd_h2s(c, (uint16_t)lget(&a, 1, 4 * part + i));
        r = (u128)o;
    } else {
        vf64 o;
        for (int i = 0; i < 2; i++) o[i] = simd_s2d(c, fv_s((uint32_t)lget(&a, 2, 2 * part + i)));
        r = (u128)o;
    }
    c->v[d] = r;
}
SI void sv_fcvtn(Cpu *c, int sz, int part, int odd, int d, int n) {
    u128 a = c->v[n], r = part ? (uint64_t)c->v[d] : 0;
    if (sz == 0) {
        for (int i = 0; i < 4; i++) lset(&r, 1, 4 * part + i, simd_s2h(c, fv_s((uint32_t)lget(&a, 2, i))));
    } else {
        for (int i = 0; i < 2; i++) {
            double x = fv_d(lget(&a, 3, i));
            lset(&r, 2, 2 * part + i, fb_s(odd ? simd_d2s_odd(c, x) : simd_d2s(c, x)));
        }
    }
    c->v[d] = r;
}

#include "simd_crypto.h"
