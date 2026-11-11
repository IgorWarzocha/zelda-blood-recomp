// SPDX-FileCopyrightText: Copyright 2026 Eden Emulator Project
// SPDX-License-Identifier: GPL-3.0-or-later
#pragma once
#include <array>
#include <vector>
#include "shader_recompiler/frontend/ampere/register_operands.h"

namespace Shader::Ampere {
struct RegisterPressure {
    Instruction instruction;
    std::vector<u64> prefix, suffix;
    bool valid = true;
    bool required = false;
};
inline u64 NativeRegisterCopy(u32 destination_bank, u32 destination, u32 source_bank, u32 source) {
    return 0x5c98000000070000ULL | (u64{10} << 44) | destination | (u64{destination_bank} << 8) |
           (u64{source_bank} << 10) | (u64{source} << 20);
}
// Preserve high guest registers in SSA while borrowing aligned low quartets
// for one native instruction. Uniform registers and encoded constants are not
// guest GPRs; the semantic operand catalogue owns that distinction.
inline RegisterPressure PrepareRegisterPressure(const Instruction& input, u32 reserved) {
    RegisterPressure result{input};
    const auto operands = NativeRegisterOperands(input);
    result.valid = operands.known;
    if (!result.valid) return result;
    for (u32 i = 0; i < operands.Bits.size(); ++i) {
        if (!operands.counts[i]) continue;
        const u32 reg = input.Bits(operands.Bits[i], 8);
        result.required |= reg != 255 && reg + operands.counts[i] > reserved;
    }
    if (!result.required) return result;
    if (reserved < 4 || reserved > 246 || (reserved & 3)) {
        result.valid = false;
        return result;
    }
    std::array<bool, 256> used{};
    std::array<bool, 64> groups{};
    for (u32 i = 0; i < operands.Bits.size(); ++i) {
        const u32 count = operands.counts[i];
        if (!count) continue;
        const u32 reg = input.Bits(operands.Bits[i], 8);
        if (reg == 255) continue;
        if (reg + count > 255) {
            result.valid = false;
            return result;
        }
        for (u32 component = 0; component < count; ++component) used[reg + component] = true;
        // Borrow an entire contiguous window, including its low-bank prefix
        // when a vector crosses the reservation boundary. Its alignment and
        // aliases must survive the rewrite, not just its first component.
        if (reg + count > reserved)
            for (u32 group = reg / 4; group <= (reg + count - 1) / 4; ++group) groups[group] = true;
    }
    // An otherwise-low operand may alias a window's prefix. Extend that window
    // to contain its complete span too; at most four operand spans participate.
    for (u32 pass = 0; pass < operands.Bits.size(); ++pass) {
        for (u32 i = 0; i < operands.Bits.size(); ++i) {
            const u32 count = operands.counts[i], reg = input.Bits(operands.Bits[i], 8);
            if (!count || reg == 255) continue;
            bool overlaps = false;
            for (u32 group = reg / 4; group <= (reg + count - 1) / 4; ++group) overlaps |= groups[group];
            if (overlaps)
                for (u32 group = reg / 4; group <= (reg + count - 1) / 4; ++group) groups[group] = true;
        }
    }
    for (u32 group = 0; group < groups.size(); ++group)
        if (groups[group]) for (u32 component = 0; component < 4; ++component) used[group * 4 + component] = true;
    std::array<u32, 64> mapped{};
    for (u32 group = 0; group < groups.size(); ++group) {
        if (!groups[group]) continue;
        const u32 first = group;
        while (group + 1 < groups.size() && groups[group + 1]) ++group;
        const u32 count = (group - first + 1) * 4;
        u32 borrow = reserved;
        bool available = false;
        while (borrow >= 4) {
            borrow -= 4;
            if (borrow + count > reserved) continue;
            available = true;
            for (u32 component = 0; component < count; ++component) available &= !used[borrow + component];
            if (available) break;
        }
        if (!available) {
            result.valid = false;
            return result;
        }
        for (u32 next = first; next <= group; ++next) mapped[next] = borrow + (next - first) * 4;
        for (u32 component = 0; component < count; ++component) {
            const u32 low = borrow + component, guest = first * 4 + component;
            const u32 bank = guest != 255 && guest >= reserved ? 1U : 0U;
            used[low] = true;
            result.prefix.push_back(NativeRegisterCopy(2, low, 0, low));
            result.prefix.push_back(NativeRegisterCopy(0, low, bank, guest));
            if (guest != 255) result.suffix.push_back(NativeRegisterCopy(bank, guest, 0, low));
            result.suffix.push_back(NativeRegisterCopy(0, low, 2, low));
        }
    }
    for (u32 i = 0; i < operands.Bits.size(); ++i) {
        if (!operands.counts[i]) continue;
        const u32 bit = operands.Bits[i], reg = input.Bits(bit, 8);
        if (reg == 255 || !groups[reg / 4]) continue;
        const u32 replacement = mapped[reg / 4] + reg % 4;
        const u32 word = bit / 32, shift = bit % 32;
        result.instruction.words[word] =
            (result.instruction.words[word] & ~(255U << shift)) | (replacement << shift);
    }
    return result;
}
} // namespace Shader::Ampere
