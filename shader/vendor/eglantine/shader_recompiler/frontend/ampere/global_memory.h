// SPDX-License-Identifier: GPL-3.0-or-later
#pragma once
#include "shader_recompiler/frontend/ampere/instruction.h"

namespace Shader::Ampere {
// LDG/STG share address widths, signed displacement and access policy fields.
// Keep the register-pressure catalogue and semantic emitter on this decoder.
// Encoding reference: Mesa NAK sm70_encode.rs, OpLd/OpSt and set_mem_access;
// bit 76 selects the descriptor spelling (desc[URn][Ra]) on native programs.
struct GlobalMemoryInstruction {
    bool store, uniform, descriptor, register_64, uniform_64;
    u32 address, uniform_address, data, type, words, order, eviction;
    s32 offset;
    bool valid;
};

inline GlobalMemoryInstruction DecodeGlobalMemory(const Instruction& insn) {
    const u32 opcode = insn.Bits(0, 12);
    const bool store = opcode == 0x386 || opcode == 0x986;
    const bool uniform = opcode == 0x981 || opcode == 0x986;
    const bool descriptor = uniform && insn.Bits(76, 1);
    const u32 type = insn.Bits(73, 3), order = insn.Bits(77, 4);
    const u32 eviction = insn.Bits(84, 3);
    const u32 low_field = store && uniform ? 0x3fU : 0U;
    const u32 variable = (uniform ? 0x0c000000U : 0U) | 0x007fff00U | low_field;
    const bool valid = type <= 6 && eviction <= 5 &&
        (order == 0 || order == 4 || order == 5 || order == 7 || order == 10) &&
        (insn.words[2] & ~variable) == 0 &&
        insn.Bits(81, 3) == (store ? 0U : 7U) &&
        (!insn.Bits(76, 1) || descriptor) &&
        insn.Bits(91, 1) == static_cast<u32>(uniform) &&
        (store || uniform || !insn.Bits(32, 8)) &&
        (store || !uniform || !insn.Bits(38, 2)) &&
        !(insn.words[3] & 0xc00001ffU);
    return {store, uniform, descriptor, insn.Bits(uniform ? 90 : 72, 1) != 0,
            uniform && insn.Bits(72, 1), insn.Bits(24, 8),
            uniform ? insn.Bits(store ? 64 : 32, 6) : 63U,
            insn.Bits(store ? 32 : 16, 8), type, type < 4 ? 1U : 1U << (type - 4),
            order, eviction, static_cast<s32>(insn.words[1]) >> 8, valid};
}
} // namespace Shader::Ampere
