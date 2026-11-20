# Adapted from LAS Recomp tools/lifter.py @ da35b83 (MIT, Copyright (c) 2026 Peiikai).
"""AArch64 memory instruction lowering."""
from lifting_bits import (
    AsmInsn, Insn, R, Unsupported, W, X, XS, bits, extend_expr, hx, set_reg, sext,
)


def guest_data_addr(ea):
    return f'guest_data_addr(c, {ea})'


class MemoryLifter:
    # ------------------------------------------------------------ loads / stores

    def ldst(self, w, pc):
        V = bits(w, 26, 1)
        if V:
            if self.sc:
                return Insn('op', self.sc.ldst(w, pc))
            return self.ldst_simd(w, pc)
        if bits(w, 24, 6) == 0b001000:
            return self.ldst_excl(w, pc)
        if bits(w, 27, 3) == 0b011 and bits(w, 24, 2) == 0:  # literal
            opc, rt = bits(w, 30, 2), bits(w, 0, 5)
            addr = guest_data_addr(hx(pc + sext(bits(w, 5, 19), 19) * 4))
            if opc == 0:
                return Insn('op', set_reg(0, rt, f'LD32({addr})'))
            if opc == 1:
                return Insn('op', set_reg(1, rt, f'LD64({addr})'))
            if opc == 2:
                return Insn('op', set_reg(1, rt, f'(int64_t)(int32_t)LD32({addr})'))
            return Insn('op', '/* prfm */')
        if bits(w, 27, 3) == 0b101:
            return self.ldst_pair(w)
        if bits(w, 27, 3) == 0b111:
            return self.ldst_reg(w)
        if (w & 0xFFE00000) == 0xD9200000 and bits(w, 10, 2):
            return self.stg(w)
        raise Unsupported(f'ldst {w:08x}')

    def stg(self, w):
        """STG (post-index, signed offset, pre-index). Horizon runs without MTE, so storing an allocation tag
        changes no memory; only the base writeback remains (1.4.3 sdk+0x640050)."""
        mode, rn = bits(w, 10, 2), bits(w, 5, 5)
        if mode == 2:
            return Insn('op', '/* stg */')
        off = sext(bits(w, 12, 9), 9) << 4
        dst = 'c->sp' if rn == 31 else f'c->x[{rn}]'
        return Insn('op', f'{dst} = {XS(rn)} + {hx(off & 0xFFFFFFFFFFFFFFFF)}; /* stg */')

    def ldst_excl(self, w, pc):
        size, o2, L, o1, rs, o0, rn, rt = (bits(w, 30, 2), bits(w, 23, 1), bits(w, 22, 1), bits(w, 21, 1),
                                           bits(w, 16, 5), bits(w, 15, 1), bits(w, 5, 5), bits(w, 0, 5))
        nbits = 8 << size
        addr = XS(rn)
        if o1:
            if o2:
                return self.cas(size, rs, rt, addr)
            if bits(w, 31, 1):
                return self.excl_pair(bits(w, 30, 1), L, rs, bits(w, 10, 5), rt, addr)
            return self.casp(bits(w, 30, 1), rs, rt, addr)
        if o2 == 0:
            if L:
                return Insn('op', set_reg(1, rt, f'ldx{nbits}(c, {addr})'))
            return Insn('op', f'{{ uint32_t st = stx{nbits}(c, {addr}, {X(rt)}); {set_reg(0, rs, "st")} }}')
        if L:
            return Insn('op', set_reg(1, rt, f'lda{nbits}({addr})'))
        return Insn('op', f'stl{nbits}({addr}, {X(rt)});')

    def excl_pair(self, sz, L, rs, rt2, rt, addr):
        """LDXP/LDAXP/STXP/STLXP. Two W registers form one 64-bit exclusive, two X registers one 128-bit."""
        if L:
            if sz:
                return Insn('op', f'{{ __uint128_t p = ldxp128(c, {addr}); '
                                  f'{set_reg(1, rt, "(uint64_t)p")} {set_reg(1, rt2, "(uint64_t)(p >> 64)")} }}')
            return Insn('op', f'{{ uint64_t p = ldx64(c, {addr}); '
                              f'{set_reg(0, rt, "p")} {set_reg(0, rt2, "p >> 32")} }}')
        if sz:
            st = f'stxp128(c, {addr}, {X(rt)}, {X(rt2)})'
        else:
            st = f'stx64(c, {addr}, (uint64_t){W(rt)} | ((uint64_t){W(rt2)} << 32))'
        return Insn('op', f'{{ uint32_t st = {st}; {set_reg(0, rs, "st")} }}')

    def cas(self, size, rs, rt, addr):
        """CAS{A}{L}{B,H}: Rs is the compare value and receives the old memory value."""
        t = f'uint{8 << size}_t'
        return Insn('op', f'{{ {t} e = ({t}){X(rs)}; __atomic_compare_exchange_n(({t} *)(uintptr_t)({addr}), &e, '
                          f'({t}){X(rt)}, 0, __ATOMIC_SEQ_CST, __ATOMIC_SEQ_CST); {set_reg(size == 3, rs, "e")} }}')

    def casp(self, sz, rs, rt, addr):
        """CASP{A}{L}: register pairs (Rs, Rs+1) compared and (Rt, Rt+1) stored as one 64- or 128-bit access."""
        if rs & 1 or rt & 1:
            raise Unsupported('casp odd register')
        if sz:
            t = '__uint128_t'
            e = f'(({t}){X(rs + 1)} << 64) | {X(rs)}'
            v = f'(({t}){X(rt + 1)} << 64) | {X(rt)}'
            lo, hi = set_reg(1, rs, '(uint64_t)e'), set_reg(1, rs + 1, '(uint64_t)(e >> 64)')
        else:
            t = 'uint64_t'
            e = f'(uint64_t){W(rs)} | ((uint64_t){W(rs + 1)} << 32)'
            v = f'(uint64_t){W(rt)} | ((uint64_t){W(rt + 1)} << 32)'
            lo, hi = set_reg(0, rs, 'e'), set_reg(0, rs + 1, 'e >> 32')
        return Insn('op', f'{{ {t} e = {e}; __atomic_compare_exchange_n(({t} *)(uintptr_t)({addr}), &e, {v}, 0, '
                          f'__ATOMIC_SEQ_CST, __ATOMIC_SEQ_CST); {lo} {hi} }}')

    def atomic(self, w):
        """LSE LD<op>{A}{L}{B,H} and SWP{A}{L}{B,H}: Rt receives the old memory value, Rs is the operand."""
        size, A, R, rs, o3, opc, rn, rt = (bits(w, 30, 2), bits(w, 23, 1), bits(w, 22, 1), bits(w, 16, 5),
                                           bits(w, 15, 1), bits(w, 12, 3), bits(w, 5, 5), bits(w, 0, 5))
        nbits = 8 << size
        t = f'uint{nbits}_t'
        p, v = f'({t} *)(uintptr_t)({XS(rn)})', f'({t}){X(rs)}'
        order = ('__ATOMIC_RELAXED', '__ATOMIC_RELEASE', '__ATOMIC_ACQUIRE', '__ATOMIC_ACQ_REL')[A << 1 | R]
        if o3:
            if opc == 4 and A and not R and rs == 31:  # LDAPR{B,H} (RCpc, ARMv8.3): acquire load
                return Insn('op', set_reg(size == 3, rt, f'__atomic_load_n({p}, __ATOMIC_ACQUIRE)'))
            if opc:
                raise Unsupported('ldapr')
            expr = f'__atomic_exchange_n({p}, {v}, {order})'
        elif opc < 4:
            fn, operand = (('add', v), ('and', f'({t})~{X(rs)}'), ('xor', v), ('or', v))[opc]
            expr = f'__atomic_fetch_{fn}({p}, {operand}, {order})'
        else:
            fn = ('smax', 'smin', 'umax', 'umin')[opc - 4]
            expr = f'atomic_{fn}{nbits}({XS(rn)}, {v})'
        return Insn('op', set_reg(size == 3, rt, expr))

    def ldst_pair(self, w):
        opc, mode, L = bits(w, 30, 2), bits(w, 23, 2), bits(w, 22, 1)
        imm7, rt2, rn, rt = sext(bits(w, 15, 7), 7), bits(w, 10, 5), bits(w, 5, 5), bits(w, 0, 5)
        if opc == 3:
            raise Unsupported('pair opc 3')
        scale = 3 if opc == 2 else 2
        off = imm7 << scale
        base = XS(rn)
        post = mode == 1
        wb = mode in (1, 3)
        ea = base if post else (f'{base} + {off}' if off >= 0 else f'{base} - {-off}')
        lines = [f'uint64_t ea = {ea};']
        first = guest_data_addr('ea')
        second = guest_data_addr(f'ea + {1 << scale}')
        if L:
            if opc == 2:
                lines.append(f'uint64_t a = LD64({first}), b = LD64({second});')
            elif opc == 1:  # LDPSW
                lines.append(f'uint64_t a = (int64_t)(int32_t)LD32({first}), b = (int64_t)(int32_t)LD32({second});')
            else:
                lines.append(f'uint64_t a = LD32({first}), b = LD32({second});')
        else:
            if opc == 2 and rn != 31 and rt == rt2 == 31:
                lines.append('rt_zero_pair(c, ea);')
            elif opc == 2:
                lines.append(f'ST64({first}, {X(rt)}); ST64({second}, {X(rt2)});')
            else:
                lines.append(f'ST32({first}, {W(rt)}); ST32({second}, {W(rt2)});')
        if wb:
            dst = 'c->sp' if rn == 31 else f'c->x[{rn}]'
            if not post:
                lines.append(f'{dst} = ea;')
            else:
                lines.append(f'{dst} = ea + {off};' if off >= 0 else f'{dst} = ea - {-off};')
        if L:
            lines.append(set_reg(1, rt, 'a'))
            lines.append(set_reg(1, rt2, 'b'))
        return Insn('op', '{ ' + ' '.join(lines) + ' }')

    def ldst_reg(self, w):
        size, opc, rn, rt = bits(w, 30, 2), bits(w, 22, 2), bits(w, 5, 5), bits(w, 0, 5)
        base = XS(rn)
        wb = None
        if bits(w, 24, 2) == 1:
            ea = f'{base} + {hx(bits(w, 10, 12) << size)}'
        else:
            kind = bits(w, 10, 2)
            if bits(w, 21, 1):
                if kind == 0:
                    return self.atomic(w)
                if kind != 2:
                    raise Unsupported('ldst reg pac')
                rm, option, S = bits(w, 16, 5), bits(w, 13, 3), bits(w, 12, 1)
                if option not in (2, 3, 6, 7):
                    raise Unsupported('ldst reg option')
                ea = f'{base} + {extend_expr(rm, option, size if S else 0)}'
            else:
                imm9 = sext(bits(w, 12, 9), 9)
                sign_imm = f'+ {imm9}' if imm9 >= 0 else f'- {-imm9}'
                if kind in (0, 2):  # unscaled, unprivileged
                    ea = f'{base} {sign_imm}'
                elif kind == 1:  # post
                    ea = base
                    wb = f'{base} {sign_imm}'
                else:  # pre
                    ea = f'{base} {sign_imm}'
                    wb = 'ea'
        nbits = 8 << size
        addr = guest_data_addr('ea')
        if opc == 0:
            parts = [f'ST{nbits}({addr}, {X(rt) if size == 3 else W(rt)});']
            load = None
        elif opc == 1:
            parts = [f'uint64_t v = LD{nbits}({addr});']
            load = set_reg(1, rt, 'v')
        elif size == 3:
            return Insn('op', '/* prfm */')
        elif size == 2 and opc == 3:
            raise Unsupported('ldst size2 opc3')
        else:
            parts = [f'uint64_t v = (uint64_t)(int64_t)(int{nbits}_t)LD{nbits}({addr});']
            load = set_reg(1 if opc == 2 else 0, rt, 'v')
        parts.insert(0, f'uint64_t ea = {ea};')
        if wb:
            # writeback before the register load, so a load into rn wins
            parts.append(f'{"c->sp" if rn == 31 else f"c->x[{rn}]"} = {wb};')
        if load:
            parts.append(load)
        return Insn('op', '{ ' + ' '.join(parts) + ' }')

    def ldst_simd(self, w, pc):
        """FP/SIMD loads and stores are passed through as asm; GPR address regs are remapped."""
        rt = bits(w, 0, 5)
        if bits(w, 27, 3) == 0b011 and bits(w, 24, 2) == 0:  # literal -> LDR (imm, offset 0) via scratch
            opc = bits(w, 30, 2)
            size, o = {0: (2, 1), 1: (3, 1), 2: (0, 3)}[opc]
            addr = pc + sext(bits(w, 5, 19), 19) * 4
            new = (size << 30) | 0x3D000000 | (o << 22) | (31 << 5) | rt
            return Insn('asm', asm=AsmInsn(new, {rt}, [], consts=[(5, addr)]))
        if bits(w, 31, 1) == 0 and bits(w, 24, 6) in (0b001100, 0b001101):  # structures
            post = bits(w, 23, 1)
            rn, rm = bits(w, 5, 5), bits(w, 16, 5)
            if bits(w, 24, 1) == 0:
                n = {0: 4, 2: 4, 4: 3, 6: 3, 7: 1, 8: 2, 10: 2}.get(bits(w, 12, 4))
                if n is None:
                    raise Unsupported('ldst multiple opcode')
            else:
                n = ((bits(w, 13, 1) << 1) | bits(w, 21, 1)) + 1
            vregs = {(rt + i) % 32 for i in range(n)}
            gprs = [(5, 'sp' if rn == 31 else rn)]
            if post and rm != 31:
                gprs.append((16, rm))
            return Insn('asm', asm=AsmInsn(w, vregs, gprs))
        rn = bits(w, 5, 5)
        gprs = [(5, 'sp' if rn == 31 else rn)]
        vregs = {rt}
        if bits(w, 27, 3) == 0b101:  # pair
            vregs.add(bits(w, 10, 5))
        elif bits(w, 27, 3) == 0b111 and bits(w, 24, 2) == 0 and bits(w, 21, 1) and bits(w, 10, 2) == 2:
            rm = bits(w, 16, 5)
            if rm != 31:
                gprs.append((16, rm))
        return Insn('asm', asm=AsmInsn(w, vregs, gprs))
