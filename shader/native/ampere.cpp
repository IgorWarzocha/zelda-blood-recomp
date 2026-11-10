// GPL-3.0-or-later. Uses Eglantine's header-only Ampere lowering, unchanged.
// The NVN layout adapter is ported in Rust from LAS Recomp nvn2_lower.cpp.
#include <cstdlib>
#include <cstring>
#include <shader_recompiler/frontend/ampere/program_capture.h>

extern "C" {
struct AmpereResult {
    uint64_t *instructions;
    size_t instruction_count;
    uint32_t *offsets;
    size_t offset_count;
    size_t error_offset;
};

void zelda_ampere_free(AmpereResult *out) {
    std::free(out->instructions);
    std::free(out->offsets);
    *out = {};
}

int zelda_ampere_lower(const uint8_t *code, size_t size, uint32_t kind, AmpereResult *out) {
    *out = {};
    try {
        std::vector<Shader::Ampere::Instruction> native;
        Shader::Ampere::ProgramCaptureState capture;
        for (size_t at = 0; at + 16 <= size; at += 16) {
            Shader::Ampere::Instruction insn;
            std::memcpy(insn.words.data(), code + at, 16);
            native.push_back(insn);
            const auto result = capture.Observe(insn, static_cast<uint32_t>(native.size() - 1));
            if (result == Shader::Ampere::ProgramCaptureState::Result::InvalidTarget) {
                out->error_offset = at;
                return 0;
            }
            if (result == Shader::Ampere::ProgramCaptureState::Result::Complete) break;
        }
        using Shader::Ampere::TessellationStage;
        const auto tessellation = kind == 2 ? TessellationStage::Control :
            kind == 3 ? TessellationStage::Evaluation : TessellationStage::None;
        const auto lowered = Shader::Ampere::LowerToMaxwell(native,
            {.geometry = kind == 4, .tensor = true, .tessellation_stage = tessellation});
        if (!lowered) { out->error_offset = lowered.error_offset; return 0; }
        out->instruction_count = lowered.instructions.size();
        out->offset_count = lowered.source_instruction_offsets.size();
        out->instructions = static_cast<uint64_t *>(std::malloc(out->instruction_count * sizeof(uint64_t)));
        out->offsets = static_cast<uint32_t *>(std::malloc(out->offset_count * sizeof(uint32_t)));
        if ((!out->instructions && out->instruction_count) || (!out->offsets && out->offset_count)) {
            zelda_ampere_free(out);
            return 0;
        }
        std::memcpy(out->instructions, lowered.instructions.data(), out->instruction_count * sizeof(uint64_t));
        std::memcpy(out->offsets, lowered.source_instruction_offsets.data(), out->offset_count * sizeof(uint32_t));
        return 1;
    } catch (...) {
        zelda_ampere_free(out);
        return 0;
    }
}
}
