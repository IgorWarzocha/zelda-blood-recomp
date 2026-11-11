// SPDX-License-Identifier: GPL-3.0-or-later
#pragma once
#include <algorithm>
#include <array>
#include <bit>
#include <optional>
#include "shader_recompiler/frontend/ampere/instruction.h"
#include "shader_recompiler/frontend/ampere/global_memory.h"

namespace Shader::Ampere {
// One source-form decoder owns both the semantic ALU emitter and register
// ownership. Immediate/cbuf/uniform bits must never be mistaken for guest GPRs.
enum class AluSourceKind : u32 { Register, Immediate, ConstantBuffer, Uniform };
struct AluSource { AluSourceKind kind; u32 bit; bool upper, wide; };
inline std::optional<AluSource> DecodeAluSource(u32 form, u32 which) {
    if (which == 0) return AluSource{AluSourceKind::Register, 24, false, false};
    if (form < 1 || form > 7 || which > 2) return std::nullopt;
    const bool wide = which == 1 ? (form == 4 || form == 5 || form == 6)
                                 : (form == 2 || form == 3 || form == 7);
    if (wide) {
        const auto kind = form == 6 || form == 7 ? AluSourceKind::Uniform
                        : form == 4 || form == 2 ? AluSourceKind::Immediate
                                                : AluSourceKind::ConstantBuffer;
        return AluSource{kind, 32, false, true};
    }
    const bool upper = which == 1 ? (form == 2 || form == 3 || form == 7) : true;
    return AluSource{AluSourceKind::Register, upper ? 64U : 32U, upper, false};
}

struct RegisterOperands {
    // Fields 16, 24, 32 and 64; widths are actual packed GPR components, not
    // source type sizes. Predicate and uniform destinations are not GPR writes.
    static constexpr std::array<u32, 4> Bits{16, 24, 32, 64};
    std::array<u32, 4> counts{}, writes{};
    bool known = true;
    bool uses_uniform = false;
    void Add(u32 bit, u32 count = 1, bool write = false) {
        for (u32 i = 0; i < Bits.size(); ++i) if (Bits[i] == bit) {
            counts[i] = std::max(counts[i], count);
            if (write) writes[i] = std::max(writes[i], count);
        }
    }
};

struct TextureResultRegisters {
    u32 components, first, second;
};
// Enabled gather/sample components are packed in increasing mask-bit order.
// FP16 packs pairs into one GPR; a split destination holds the second pair.
inline TextureResultRegisters NativeTextureResults(u32 mask, bool half, bool split) {
    const u32 components = std::popcount(mask);
    return {components,
            half ? (split ? (components ? 1U : 0U) : (components + 1) / 2)
                 : split ? std::min(components, 2U) : components,
            split && components > 2 ? (half ? 1U : components - 2) : 0U};
}

// The catalogue covers the existing LowerToMaxwell semantic switch. Unknown
// opcodes remain errors; no catch-all "four possible registers" interpretation.
inline RegisterOperands NativeRegisterOperands(const Instruction& insn) {
    RegisterOperands out;
    const u32 op = insn.Bits(0, 12), form = insn.Bits(9, 3);
    const auto read = [&](u32 bit, u32 n = 1) { out.Add(bit, n); };
    const auto write = [&](u32 bit = 16, u32 n = 1) { out.Add(bit, n, true); };
    const auto alu = [&](u32 which, u32 n = 1) {
        const auto source = DecodeAluSource(form, which);
        if (!source) out.known = false;
        else if (source->kind == AluSourceKind::Register) read(source->bit, n);
        else if (source->kind == AluSourceKind::Uniform) out.uses_uniform = true;
    };
    const auto binary = [&] { write(); alu(0); alu(1); };
    const auto ternary = [&] { binary(); alu(2); };
    const auto width = [&] { const u32 n = insn.Bits(73, 3); return n == 6 ? 4U : n == 5 ? 2U : 1U; };
    const u32 dimension = insn.Bits(61, 3);
    const u32 channels = std::popcount(insn.Bits(72, 4));
    const bool split = insn.Bits(64, 8) != 255;
    const auto texture_outputs = [&](bool half = false, bool always_split = false) {
        const bool separated = split || always_split;
        const auto result = NativeTextureResults(insn.Bits(72, 4), half, separated);
        write(16, result.first);
        write(64, result.second);
    };
    const auto surface_coordinates = [&] { return dimension >= 4 ? 3U : dimension == 3 ? 2U : 1U; };
    switch (op) {
    // ALU source families use precisely the same register/immediate/cbuf/UR
    // resolver as operand() below. LEA.HI and wide multiply have separate spans.
    case 0x223: case 0x423: case 0x623: case 0x823: case 0xa23: case 0xc23: case 0xe23:
    case 0x224: case 0x424: case 0x624: case 0x824: case 0xa24: case 0xc24: case 0xe24:
    case 0x226: case 0x231: case 0x431: case 0x631: case 0x831: case 0xa31:
        ternary(); break;
    case 0x220: case 0x820: case 0xa20: case 0xc20:
    case 0x209: case 0x809: case 0xa09: case 0xc09:
    case 0x207: case 0x807: case 0xa07: case 0xc07:
    case 0x208: case 0x808: case 0xa08: case 0xc08:
    case 0x20a: case 0x80a: case 0xa0a: case 0xc0a:
    case 0x217: case 0x817: case 0xa17: case 0xc17:
    case 0x232: case 0x832: case 0xa32: case 0x240: case 0x840:
        binary(); break;
    case 0x221: case 0x421: case 0x621: case 0x821: case 0xa21: case 0xe21:
    case 0x230: case 0x430: case 0x630: case 0x233: case 0x433: case 0x633:
        write(); alu(0); alu(form == 2 || form == 3 || form == 7 ? 2 : 1); break;
    case 0x20b: case 0x80b: case 0xa0b: case 0xc0b:
    case 0x20c: case 0x80c: case 0xa0c: case 0xc0c:
        alu(0); alu(1); break; // predicate outputs, not Rd
    case 0x234: case 0x434:
        read(24); if (op == 0x234) read(32); break;
    case 0x212: case 0x812: case 0xa12: case 0xc12:
    case 0x210: case 0x810: case 0xa10: case 0xc10:
        binary(); read(64); break;
    case 0x211: case 0x811: case 0xa11: case 0xc11:
        binary(); if (insn.Bits(80, 1)) read(64); break;
    case 0x219: case 0xa19: case 0xc19:
        binary(); read(64); break;
    case 0x23e: case 0xa3e:
        write(); alu(insn.Bits(78, 1) ? 2 : 0); alu(1); break;
    case 0x225: case 0x227: case 0x625: case 0x825: case 0x827: case 0xa27:
        write(16, op == 0x225 || op == 0x625 || op == 0x825 ? 2 : 1);
        read(24); alu(1); if (op != 0x625) read(64, 2); break;
    // Unary register sources occupy 32, not the otherwise unrelated Ra field.
    case 0x202: case 0x304: case 0x305: case 0x306: case 0x307: case 0x308:
    case 0x300: case 0x309: case 0x301: case 0x245: case 0xa45: case 0xc45:
    case 0x213: case 0xa13: case 0xc13: case 0xd00: case 0xd09:
        write(); alu(1); break;
    case 0x243:
        write(); read(24); read(32); break;
    case 0x311:
        write(16, 2); read(32); break;
    case 0x312:
        write(); read(32, 2); break;
    case 0x805: case 0x34e:
        write(16, 2); break;
    case 0x802: case 0xa02: case 0x908: case 0xb08: case 0xb05: case 0x905:
    case 0xb07: case 0x845: case 0x906: case 0x919: case 0x806: case 0x326:
        write(); break;
    case 0xc02: case 0xc3e: case 0xd08: case 0xd05: case 0xd06: case 0x526:
        out.uses_uniform = true; write(); break;
    case 0x803: case 0x81a: case 0xf89: case 0x23a: case 0x923:
        write(); read(24); break;
    case 0x804: case 0xf8c:
        read(24); break; // uniform/predicate destination, or no atomic result
    case 0x3c2: case 0x3c4:
        out.uses_uniform = true; read(24); break;
    case 0x3a1:
        read(24, insn.Bits(73, 1) ? 2 : 1); break;
    case 0x816: case 0x822: case 0x989:
        write(); read(24); read(64); break;
    case 0x589:
        write(); read(24); read(32); break;
    case 0x819:
        write(); read(24); read(64); break;
    case 0x419:
        write(); read(64); break;
    case 0x23c:
        write(16, 2); read(24, insn.Bits(75, 1) ? 4 : 2);
        read(32, insn.Bits(75, 1) ? 2 : 1); read(64, 2); break;
    case 0x83b:
        out.uses_uniform = insn.Bits(91, 1);
        write(16, 1U << insn.Bits(72, 2)); read(24); break;
    // Memory widths are GPR words; ordinary offsets remain GPRs even when the
    // base/descriptor is uniform. Do not remap the UR field as a GPR address.
    case 0xb82:
        write(16, width()); read(24); break;
    case 0x984: case 0x388: case 0x988:
        out.uses_uniform = op != 0x388 && insn.Bits(91, 1);
        if (op == 0x984) write(16, width()); else read(32, width());
        read(24); break;
    case 0x381: case 0x981: case 0x386: case 0x986: {
        const auto memory = DecodeGlobalMemory(insn);
        out.uses_uniform = memory.uniform;
        if (memory.store) read(32, memory.words); else write(16, memory.words);
        read(24, memory.register_64 ? 2 : 1); break;
    }
    case 0x387: case 0x983: case 0x987:
        out.uses_uniform = insn.Bits(91, 1);
        if (op == 0x983) write(16, width()); else read(32, width());
        read(24); break;
    case 0xfae:
        read(16); read(24, 2); break; // shared address is not a destination
    case 0x98e:
        out.uses_uniform = insn.Bits(24, 8) == 255;
        read(24, insn.Bits(72, 1) ? 2 : 1);
        read(32); break; // supported RED types are U32/S32/F32, all one GPR
    case 0x38c: case 0x3a8:
        write(); read(24, op == 0x3a8 ? 2 : 1); read(32); break;
    case 0x3a9: case 0x38d:
        write(); read(24, op == 0x3a9 && insn.Bits(72, 1) ? 2 : 1);
        read(32); read(64); break; // separate compare and replacement, 32-bit CAS
    case 0x9a8:
        out.uses_uniform = true; write(); read(32); break;
    case 0x321:
        write(16, insn.Bits(74, 2) + 1); read(32); break;
    case 0x322:
        read(32, insn.Bits(74, 2) + 1); read(64); break;
    case 0x324: case 0x924:
        write(); read(24); if (op == 0x324) read(32); break;
    case 0x927:
        read(24); read(32); break;
    case 0x998: case 0x99c:
        if (op == 0x998) write(16, channels); else read(32, channels);
        read(24, surface_coordinates()); read(64); break;
    case 0xb97: case 0xb9b:
        if (op == 0xb97) write(16, channels); else read(32, channels);
        read(24, surface_coordinates()); break;
    case 0xb9d:
        read(24, 2); read(32); break;
    case 0x593:
        write(); read(24, surface_coordinates()); read(32); break;
    case 0x59f:
        read(24, 2); read(32); break;
    // Texture coordinates, meta arguments and split/half-packed results.
    case 0xb6c: case 0xf6c:
        out.uses_uniform = op == 0xf6c;
        texture_outputs(false, true); read(24, dimension == 5 ? 3 : 2); read(32, 4); break;
    case 0xb6f: case 0x370:
        texture_outputs(); read(24, op == 0x370 ? 2 : 1); break;
    case 0xb66: case 0xf66: {
        out.uses_uniform = op == 0xf66;
        texture_outputs(op == 0xb66 && insn.Bits(79, 1));
        if (op == 0xb66 && insn.Bits(78, 1)) {
            // MS replaces the LOD operand with a sample index: x,y | sample,
            // or layer,x | y,sample for the array form.
            read(24, 2); read(32, dimension == 5 ? 2 : 1); break;
        }
        const bool level = op == 0xb66 && insn.Bits(87, 3) == 3;
        const bool offsets = op == 0xb66 && insn.Bits(76, 1);
        read(24, dimension == 2 || dimension == 5 || (dimension == 1 && (level || offsets)) ? 2 : 1);
        if (dimension != 0 || level) read(32, level && (offsets || dimension == 5) ? 2 : 1);
        break;
    }
    case 0x367: {
        texture_outputs();
        const u32 n = std::array<u32, 8>{1, 2, 3, 0, 0, 3, 0, 0}[dimension] + 1;
        read(24, (n + 1) / 2); read(32, n / 2); break;
    }
    case 0xb69: case 0xf69: case 0x36a: {
        out.uses_uniform = op == 0xf69;
        texture_outputs();
        const u32 n = dimension < 4 ? std::array<u32, 4>{1, 2, 3, 3}[dimension] : 0;
        const u32 a = insn.Bits(32, 8) == 255 || op == 0x36a ? n : (n + 1) / 2;
        read(24, a); read(32, op == 0x36a ? 1 : n - a); break;
    }
    case 0xb63: case 0xf63: {
        out.uses_uniform = op == 0xf63;
        texture_outputs(insn.Bits(79, 1));
        const bool meta = insn.Bits(76, 2) || insn.Bits(78, 1) || dimension == 5;
        read(24, meta ? 2 : 1); read(32, insn.Bits(76, 2) == 2 ? 2 : 1); break;
    }
    case 0xb60: case 0xf60: case 0x361: {
        out.uses_uniform = op == 0xf60;
        texture_outputs(insn.Bits(79, 1));
        const u32 lod = insn.Bits(87, 3);
        const u32 coordinates = std::array<u32, 8>{1, 2, 3, 3, 2, 3, 0, 4}[dimension];
        const u32 n = coordinates + (op == 0x361 ? 1 : 0) + (lod == 2 || lod == 3 || lod == 6 || lod == 7 ? 1 : 0)
                      + insn.Bits(76, 1) + insn.Bits(78, 1);
        const u32 a = op == 0x361 && !insn.Bits(60, 1) ? coordinates
                      : n <= 4 ? (n + 1) / 2 : op == 0x361 ? coordinates : 4;
        read(24, a); read(32, n - a); break;
    }
    case 0x949:
        read(24); break;
    // Uniform-only operations, predicate operations, and control operations
    // whose lowering never reads/writes the fields as physical guest GPRs.
    case 0x2a4: case 0x4a4: case 0x8a4: case 0x891: case 0x890: case 0x290:
    case 0x292: case 0x892: case 0x291: case 0x896: case 0x8a5: case 0x2a5:
    case 0x886: case 0x89c: case 0x883: case 0x882: case 0xc82:
    case 0xab9: case 0xabb: case 0x899: case 0x2bd: case 0x2be: case 0x2bf:
    case 0x9c3:
    case 0x28c: case 0x88c: case 0x287: case 0x887:
    case 0x299: case 0x499: case 0x958:
        out.uses_uniform = true; break;
    case 0x81c:
        out.uses_uniform = insn.Bits(67, 1); break;
    case 0x947:
        out.uses_uniform = insn.Bits(91, 1); break;
    case 0x80d: case 0x918: case 0x992: case 0x9ab: case 0xb1d: case 0x91a: case 0x9af:
    case 0x944: case 0x950: case 0x945: case 0x941: case 0x942: case 0x948:
    case 0x94d: case 0x95b: case 0x95c:
        break;
    default:
        out.known = false;
    }
    return out;
}
} // namespace Shader::Ampere
