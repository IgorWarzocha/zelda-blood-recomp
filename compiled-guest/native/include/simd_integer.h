// Adapted from LAS Recomp runtime/simd.h @ da35b83 (MIT, Copyright (c) 2026 Peiikai).
// Integer lanes and structured memory operations. Also provides lane access for FP conversions.
#pragma once

// ---- integer lanes (complex ops run lane by lane; constant sizes fold to plain loads/stores)
SI uint64_t lmask(int sz) { return sz == 3 ? ~0ull : (1ull << (8 << sz)) - 1; }
SI int64_t lsx(uint64_t v, int sz) { int s = 64 - (8 << sz); return (int64_t)(v << s) >> s; }
SI uint64_t lget(const u128 *v, int sz, int i) {
    const uint8_t *p = (const uint8_t *)v + (i << sz);
    switch (sz) {
    case 0: return *p;
    case 1: return *(const sa16 *)p;
    case 2: return *(const sa32 *)p;
    default: return *(const sa64 *)p;
    }
}
SI void lset(u128 *v, int sz, int i, uint64_t x) {
    uint8_t *p = (uint8_t *)v + (i << sz);
    switch (sz) {
    case 0: *p = (uint8_t)x; break;
    case 1: *(sa16 *)p = (uint16_t)x; break;
    case 2: *(sa32 *)p = (uint32_t)x; break;
    default: *(sa64 *)p = x; break;
    }
}
SI uint64_t sat_s(__int128 v, int sz) {
    __int128 hi = ((__int128)1 << ((8 << sz) - 1)) - 1, lo = -hi - 1;
    return (uint64_t)(v > hi ? hi : v < lo ? lo : v) & lmask(sz);
}
SI uint64_t sat_u(__int128 v, int sz) {
    __int128 hi = ((__int128)1 << (8 << sz)) - 1;
    return (uint64_t)(v > hi ? hi : v < 0 ? 0 : v);
}
SI uint64_t sat_uu(unsigned __int128 v, int sz) { return v > lmask(sz) ? lmask(sz) : (uint64_t)v; }
SI __int128 shl128(__int128 v, int s) { return (__int128)((unsigned __int128)v << s); }
// right shift by s >= 1 with optional rounding, as an infinite-precision value
SI __int128 lshr_s(int64_t v, int s, int rnd) {
    if (s > 100) s = 100;
    return rnd ? ((__int128)v + ((__int128)1 << (s - 1))) >> s : (__int128)v >> s;
}
SI unsigned __int128 lshr_u(uint64_t v, int s, int rnd) {
    if (s > 100) s = 100;
    return rnd ? ((unsigned __int128)v + ((unsigned __int128)1 << (s - 1))) >> s : (unsigned __int128)v >> s;
}
SI uint64_t pmul64(uint64_t a, uint64_t b, uint64_t *hi) { // carry-less
    uint64_t lo = 0, h = 0;
    for (int i = 0; i < 64; i++)
        if ((b >> i) & 1) lo ^= a << i, h ^= i ? a >> (64 - i) : 0;
    if (hi) *hi = h;
    return lo;
}

enum {
    LOP_SQADD, LOP_UQADD, LOP_SQSUB, LOP_UQSUB, LOP_SUQADD, LOP_USQADD,
    LOP_SHL, LOP_RSHL, LOP_QSHL, LOP_QRSHL, // register shifts (b = signed byte), U selects unsigned
    LOP_SHLI, LOP_QSHLI, LOP_QSHLUI, LOP_SHRI, LOP_RSHRI, LOP_SRAI, LOP_RSRAI, LOP_SRI, LOP_SLI,
    LOP_SQDMULH, LOP_SQRDMULH, LOP_PMUL,
    LOP_SQABS, LOP_SQNEG, LOP_ABS, LOP_NEG, LOP_CLS, LOP_CLZ, LOP_CNT, LOP_RBIT, LOP_URECPE, LOP_URSQRTE,
    LOP_HADD, LOP_RHADD, LOP_HSUB, LOP_ABD, LOP_ABA,
    // long: result lanes sz+1
    LOP_ADDL, LOP_SUBL, LOP_ABDL, LOP_ABAL, LOP_MLAL, LOP_MLSL, LOP_MULL, LOP_ADDW, LOP_SUBW,
    LOP_SQDMULL, LOP_SQDMLAL, LOP_SQDMLSL, LOP_PMULL, LOP_SHLL,
    // narrow: sz = destination lane size, a/b are sz+1
    LOP_XTN, LOP_SQXTN, LOP_UQXTN, LOP_SQXTUN, LOP_SHRN, LOP_RSHRN, LOP_QSHRN, LOP_QRSHRN, LOP_QSHRUN,
    LOP_QRSHRUN, LOP_ADDHN, LOP_RADDHN, LOP_SUBHN, LOP_RSUBHN,
    LOP_SHLLI, // SSHLL/USHLL: extend, shift (long)
};
#define LOP_U 256 // unsigned variant flag

SI uint64_t lop(int op, int sz, uint64_t a, uint64_t b, uint64_t d) {
    int u = op >> 8, es = 8 << sz;
    op &= 255;
    int64_t sa = lsx(a, sz), sb = lsx(b, sz);
    __int128 xa = u ? (__int128)a : (__int128)sa, xb = u ? (__int128)b : (__int128)sb; // extended operands
    int sh = (int8_t)b;
    switch (op) {
    case LOP_SQADD: return sat_s((__int128)sa + sb, sz);
    case LOP_UQADD: return sat_u((__int128)a + b, sz);
    case LOP_SQSUB: return sat_s((__int128)sa - sb, sz);
    case LOP_UQSUB: return sat_u((__int128)a - b, sz);
    case LOP_SUQADD: return sat_s((__int128)lsx(d, sz) + a, sz);
    case LOP_USQADD: return sat_u((__int128)d + sa, sz);
    case LOP_SHL: case LOP_RSHL: case LOP_QSHL: case LOP_QRSHL: {
        int sat = op == LOP_QSHL || op == LOP_QRSHL, rnd = op == LOP_RSHL || op == LOP_QRSHL;
        if (sh >= 0) {
            if (sat) return u ? sat_uu((unsigned __int128)a << (sh > 64 ? 64 : sh), sz)
                              : sat_s(shl128(sa, sh > 64 ? 64 : sh), sz);
            return sh >= es ? 0 : a << sh;
        }
        return u ? (uint64_t)lshr_u(a, -sh, rnd) : (uint64_t)lshr_s(sa, -sh, rnd);
    }
    case LOP_SHLI: return a << b;
    case LOP_QSHLI: return u ? sat_uu((unsigned __int128)a << b, sz) : sat_s(shl128(sa, (int)b), sz);
    case LOP_QSHLUI: return sat_u(shl128(sa, (int)b), sz);
    case LOP_SHRI: return u ? (uint64_t)lshr_u(a, (int)b, 0) : (uint64_t)lshr_s(sa, (int)b, 0);
    case LOP_RSHRI: return u ? (uint64_t)lshr_u(a, (int)b, 1) : (uint64_t)lshr_s(sa, (int)b, 1);
    case LOP_SRAI: return d + (u ? (uint64_t)lshr_u(a, (int)b, 0) : (uint64_t)lshr_s(sa, (int)b, 0));
    case LOP_RSRAI: return d + (u ? (uint64_t)lshr_u(a, (int)b, 1) : (uint64_t)lshr_s(sa, (int)b, 1));
    case LOP_SRI: {
        uint64_t m = (int)b >= es ? 0 : lmask(sz) >> b;
        return (d & ~m) | ((int)b >= es ? 0 : a >> b);
    }
    case LOP_SLI: { uint64_t m = (lmask(sz) << b) & lmask(sz); return (d & ~m) | ((a << b) & m); }
    case LOP_SQDMULH: return sat_s(((__int128)sa * sb * 2) >> es, sz);
    case LOP_SQRDMULH: return sat_s(((__int128)sa * sb * 2 + ((__int128)1 << (es - 1))) >> es, sz);
    case LOP_PMUL: return pmul64(a, b, 0);
    case LOP_SQABS: return sat_s(sa < 0 ? -(__int128)sa : sa, sz);
    case LOP_SQNEG: return sat_s(-(__int128)sa, sz);
    case LOP_ABS: return sa < 0 ? (uint64_t)-sa : (uint64_t)sa;
    case LOP_NEG: return -a;
    case LOP_CLS: {
        uint64_t x = (uint64_t)(sa ^ (sa >> 1)) & lmask(sz);
        return (x ? (uint64_t)__builtin_clzll(x << (64 - es)) : (uint64_t)es) - 1;
    }
    case LOP_CLZ: return a ? (uint64_t)__builtin_clzll(a << (64 - es)) : (uint64_t)es;
    case LOP_CNT: return (uint64_t)__builtin_popcountll(a);
    case LOP_RBIT: return __builtin_bitreverse8((uint8_t)a);
    case LOP_URECPE: return (a >> 31) ? (uint64_t)(256 | simd_recip_tab[(a >> 23) & 255]) << 23 : 0xffffffffull;
    case LOP_URSQRTE: return (a >> 30) ? (uint64_t)(256 | simd_rsqrt_tab[((a >> 23) & 511) - 128]) << 23 : 0xffffffffull;
    case LOP_HADD: return (uint64_t)((xa + xb) >> 1);
    case LOP_RHADD: return (uint64_t)((xa + xb + 1) >> 1);
    case LOP_HSUB: return (uint64_t)((xa - xb) >> 1);
    case LOP_ABD: return (uint64_t)(xa > xb ? xa - xb : xb - xa);
    case LOP_ABA: return d + (uint64_t)(xa > xb ? xa - xb : xb - xa);
    case LOP_ADDL: return (uint64_t)(xa + xb);
    case LOP_SUBL: return (uint64_t)(xa - xb);
    case LOP_ABDL: return (uint64_t)(xa > xb ? xa - xb : xb - xa);
    case LOP_ABAL: return d + (uint64_t)(xa > xb ? xa - xb : xb - xa);
    case LOP_MLAL: return d + (uint64_t)(xa * xb);
    case LOP_MLSL: return d - (uint64_t)(xa * xb);
    case LOP_MULL: return (uint64_t)(xa * xb);
    case LOP_ADDW: return a + (uint64_t)xb;
    case LOP_SUBW: return a - (uint64_t)xb;
    case LOP_SQDMULL: return sat_s((__int128)sa * sb * 2, sz + 1);
    case LOP_SQDMLAL: return sat_s((__int128)lsx(d, sz + 1) + (__int128)lsx(sat_s((__int128)sa * sb * 2, sz + 1), sz + 1), sz + 1);
    case LOP_SQDMLSL: return sat_s((__int128)lsx(d, sz + 1) - (__int128)lsx(sat_s((__int128)sa * sb * 2, sz + 1), sz + 1), sz + 1);
    case LOP_PMULL: return pmul64(a, b, 0);
    case LOP_SHLL: return a << es;
    // narrowing: a (and b for xHN) are 2*es wide
    case LOP_XTN: return a;
    case LOP_SQXTN: return sat_s(lsx(a, sz + 1), sz);
    case LOP_UQXTN: return sat_u(a, sz);
    case LOP_SQXTUN: return sat_u(lsx(a, sz + 1), sz);
    case LOP_SHRN: return a >> b;
    case LOP_RSHRN: return (uint64_t)lshr_u(a, (int)b, 1);
    case LOP_QSHRN: case LOP_QRSHRN: {
        int rnd = op == LOP_QRSHRN;
        return u ? sat_u((__int128)lshr_u(a, (int)b, rnd), sz) : sat_s(lshr_s(lsx(a, sz + 1), (int)b, rnd), sz);
    }
    case LOP_QSHRUN: return sat_u(lshr_s(lsx(a, sz + 1), (int)b, 0), sz);
    case LOP_QRSHRUN: return sat_u(lshr_s(lsx(a, sz + 1), (int)b, 1), sz);
    case LOP_ADDHN: return (a + b) >> es;
    case LOP_RADDHN: return (a + b + (1ull << (es - 1))) >> es;
    case LOP_SUBHN: return (a - b) >> es;
    case LOP_RSUBHN: return (a - b + (1ull << (es - 1))) >> es;
    case LOP_SHLLI: return (uint64_t)xa << b;
    }
    return 0;
}

// Generic lane loop: ne lanes; result lane i (size szd) goes to lane offd+i of d (other lanes kept when keep,
// else zero); a = n lane offn+i (size szn), b = m lane offm+i (size szm), or lane bidx of m when bidx >= 0,
// or the constant bimm when m < 0; the accumulator is d's old lane offd+i.
SI void sl_gen(Cpu *c, int op, int sz, int ne, int d, int szd, int offd, int keep, int n, int szn, int offn, int m,
               int szm, int offm, int bidx, uint64_t bimm) {
    u128 a = c->v[n], b = m >= 0 ? c->v[m] : 0, o = c->v[d], r = keep ? o : 0;
    for (int i = 0; i < ne; i++) {
        uint64_t y = m < 0 ? bimm : lget(&b, szm, bidx >= 0 ? bidx : offm + i);
        lset(&r, szd, offd + i, lop(op, sz, lget(&a, szn, offn + i), y, lget(&o, szd, offd + i)));
    }
    c->v[d] = r;
}
// SDOT/UDOT (vector): four byte products accumulate into each 32-bit lane modulo 2^32.
// Bytes are widened before the multiply, so a pair of 255*255 products fits in the
// 32-bit madd result. Adjacent pairs are one lane. Q = 0 keeps only the low two lanes.
SI void sl_dot(Cpu *c, int u, int Q, int d, int n, int m) {
    __m128i a, b, acc;
    memcpy(&a, &c->v[n], sizeof a);
    memcpy(&b, &c->v[m], sizeof b);
    memcpy(&acc, &c->v[d], sizeof acc);
    __m128i zero = _mm_setzero_si128();
    __m128i ah = u ? zero : _mm_cmpgt_epi8(zero, a);
    __m128i bh = u ? zero : _mm_cmpgt_epi8(zero, b);
    __m128i lo = _mm_madd_epi16(_mm_unpacklo_epi8(a, ah), _mm_unpacklo_epi8(b, bh));
    __m128i hi = Q ? _mm_madd_epi16(_mm_unpackhi_epi8(a, ah), _mm_unpackhi_epi8(b, bh)) : zero;
    __m128 even = _mm_shuffle_ps(_mm_castsi128_ps(lo), _mm_castsi128_ps(hi), 0x88);
    __m128 odd = _mm_shuffle_ps(_mm_castsi128_ps(lo), _mm_castsi128_ps(hi), 0xDD);
    __m128i sum = _mm_add_epi32(_mm_add_epi32(_mm_castps_si128(even), _mm_castps_si128(odd)), acc);
    if (Q) memcpy(&c->v[d], &sum, sizeof sum);
    else c->v[d] = (u128)(uint64_t)_mm_cvtsi128_si64(sum);
}
// SADDLP/UADDLP/SADALP/UADALP
SI void sl_addlp(Cpu *c, int u, int acc, int Q, int sz, int d, int n) {
    u128 a = c->v[n], o = c->v[d], r = 0;
    for (int i = 0; i < (4 << Q) >> sz; i++) {
        uint64_t x = lget(&a, sz, 2 * i), y = lget(&a, sz, 2 * i + 1);
        uint64_t s = u ? x + y : (uint64_t)(lsx(x, sz) + lsx(y, sz));
        lset(&r, sz + 1, i, s + (acc ? lget(&o, sz + 1, i) : 0));
    }
    c->v[d] = r;
}
// ADDV, SADDLV/UADDLV, SMAXV/UMAXV, SMINV/UMINV (op 0..3; u = unsigned)
SI void sl_across(Cpu *c, int op, int u, int Q, int sz, int d, int n) {
    u128 a = c->v[n];
    int ne = (8 << Q) >> sz;
    int64_t acc = u ? (int64_t)lget(&a, sz, 0) : lsx(lget(&a, sz, 0), sz);
    for (int i = 1; i < ne; i++) {
        int64_t x = u ? (int64_t)lget(&a, sz, i) : lsx(lget(&a, sz, i), sz);
        if (op <= 1) acc += x;
        else if (op == 2) acc = u ? ((uint64_t)x > (uint64_t)acc ? x : acc) : (x > acc ? x : acc);
        else acc = u ? ((uint64_t)x < (uint64_t)acc ? x : acc) : (x < acc ? x : acc);
    }
    c->v[d] = (uint64_t)acc & lmask(op == 1 ? sz + 1 : sz);
}
// PMULL2/PMULL 1Q (64x64 -> 128 carry-less)
SI void sl_pmull64(Cpu *c, int part, int d, int n, int m) {
    uint64_t hi, lo = pmul64(((sa64 *)&c->v[n])[part], ((sa64 *)&c->v[m])[part], &hi);
    c->v[d] = ((u128)hi << 64) | lo;
}

// TBL / TBX with len+1 table registers
SI void sv_tbl(Cpu *c, int Q, int len, int tbx, int d, int n, int m) {
    uint8_t tab[64];
    for (int i = 0; i <= len; i++) memcpy(tab + 16 * i, &c->v[(n + i) & 31], 16);
    u128 idx = c->v[m], o = c->v[d], r = 0;
    for (int i = 0; i < 8 << Q; i++) {
        unsigned k = (unsigned)lget(&idx, 0, i);
        lset(&r, 0, i, k < 16u * (len + 1) ? tab[k] : tbx ? lget(&o, 0, i) : 0);
    }
    c->v[d] = r;
}

// ---- loads / stores of lanes
SI uint64_t simd_ld(uint64_t a, int sz) {
    switch (sz) {
    case 0: return LD8(a);
    case 1: return LD16(a);
    case 2: return LD32(a);
    default: return LD64(a);
    }
}
SI void simd_st(uint64_t a, int sz, uint64_t v) {
    switch (sz) {
    case 0: ST8(a, v); break;
    case 1: ST16(a, v); break;
    case 2: ST32(a, v); break;
    default: ST64(a, v); break;
    }
}
// LDn/STn (multiple structures): selem interleaved registers, rpt repeats (LD1 with 2-4 registers)
SI void sl_ldm(Cpu *c, int Q, int sz, int selem, int rpt, int t, uint64_t ea) {
    u128 r[4] = {0, 0, 0, 0};
    int ne = (8 << Q) >> sz;
    for (int k = 0; k < rpt; k++)
        for (int e = 0; e < ne; e++)
            for (int s = 0; s < selem; s++, ea += 1 << sz) lset(&r[k + s], sz, e, simd_ld(ea, sz));
    for (int i = 0; i < rpt + selem - 1; i++) c->v[(t + i) & 31] = r[i];
}
SI void sl_stm(Cpu *c, int Q, int sz, int selem, int rpt, int t, uint64_t ea) {
    u128 r[4];
    int ne = (8 << Q) >> sz;
    for (int i = 0; i < rpt + selem - 1; i++) r[i] = c->v[(t + i) & 31];
    for (int k = 0; k < rpt; k++)
        for (int e = 0; e < ne; e++)
            for (int s = 0; s < selem; s++, ea += 1 << sz) simd_st(ea, sz, lget(&r[k + s], sz, e));
}
// single structure: lane idx of selem registers; LDnR replicates into every lane
SI void sl_lds(Cpu *c, int sz, int selem, int idx, int t, uint64_t ea) {
    for (int s = 0; s < selem; s++) {
        u128 v = c->v[(t + s) & 31];
        lset(&v, sz, idx, simd_ld(ea + (s << sz), sz));
        c->v[(t + s) & 31] = v;
    }
}
SI void sl_sts(Cpu *c, int sz, int selem, int idx, int t, uint64_t ea) {
    for (int s = 0; s < selem; s++) simd_st(ea + (s << sz), sz, lget(&c->v[(t + s) & 31], sz, idx));
}
SI void sl_ldr(Cpu *c, int Q, int sz, int selem, int t, uint64_t ea) {
    uint64_t x[4];
    for (int s = 0; s < selem; s++) x[s] = simd_ld(ea + (s << sz), sz);
    for (int s = 0; s < selem; s++) {
        u128 v = 0;
        for (int e = 0; e < (8 << Q) >> sz; e++) lset(&v, sz, e, x[s]);
        c->v[(t + s) & 31] = v;
    }
}
