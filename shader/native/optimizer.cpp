// Process-isolated maintained optimizer with the enabled-device validator options.
#include <spirv-tools/libspirv.h>
#include <cstdio>
#include <cstring>
#include <vector>

static void message(spv_message_level_t, const char *,
                    const spv_position_t *position, const char *text) {
  std::fprintf(stderr, "line %zu: %s\n", position ? position->index : 0, text);
}

int main(int argc, char **argv) {
  bool offsets = false;
  bool validate_only = false;
  std::vector<const char *> passes;
  for (int i = 1; i < argc; ++i) {
    const char *arg = argv[i];
    if (!std::strcmp(arg, "--allow-offset-texture-operand")) {
      offsets = true;
    } else if (!std::strcmp(arg, "--validate-only")) {
      validate_only = true;
    } else if (!std::strcmp(arg, "--target-env=vulkan1.4") ||
               !std::strcmp(arg, "--preserve-bindings") ||
               !std::strcmp(arg, "--preserve-interface") ||
               !std::strcmp(arg, "--preserve-spec-constants") ||
               !std::strcmp(arg, "-")) {
    } else if (!std::strcmp(arg, "-o") && i + 1 < argc &&
               !std::strcmp(argv[i + 1], "-")) {
      ++i;
    } else {
      passes.push_back(arg);
    }
  }
  std::vector<uint32_t> input;
  uint32_t buffer[4096];
  size_t bytes;
  while ((bytes = std::fread(buffer, 1, sizeof(buffer), stdin)) != 0) {
    if (bytes % sizeof(uint32_t)) {
      std::fputs("unaligned SPIR-V input\n", stderr);
      return 1;
    }
    input.insert(input.end(), buffer, buffer + bytes / sizeof(uint32_t));
  }
  if (std::ferror(stdin)) {
    return 1;
  }
  auto validator = spvValidatorOptionsCreate();
  spvValidatorOptionsSetAllowOffsetTextureOperand(validator, offsets);
  if (validate_only) {
    bool valid = false;
    const auto context = spvContextCreate(SPV_ENV_VULKAN_1_4);
    if (context) {
      spv_const_binary_t binary{input.data(), input.size()};
      spv_diagnostic diagnostic = nullptr;
      valid = spvValidateWithOptions(context, validator, &binary, &diagnostic) ==
              SPV_SUCCESS;
      if (diagnostic) {
        spvDiagnosticPrint(diagnostic);
        spvDiagnosticDestroy(diagnostic);
      }
      spvContextDestroy(context);
    } else {
      std::fputs("could not create validation context\n", stderr);
    }
    spvValidatorOptionsDestroy(validator);
    return valid ? 0 : 1;
  }
  auto optimizer = spvOptimizerCreate(SPV_ENV_VULKAN_1_4);
  spvOptimizerSetMessageConsumer(optimizer, message);
  if (passes.empty() ||
      !spvOptimizerRegisterPassesFromFlagsWhilePreservingTheInterface(
          optimizer, passes.data(), passes.size())) {
    spvOptimizerDestroy(optimizer);
    spvValidatorOptionsDestroy(validator);
    return 1;
  }
  auto options = spvOptimizerOptionsCreate();
  spvOptimizerOptionsSetRunValidator(options, true);
  spvOptimizerOptionsSetValidatorOptions(options, validator);
  spvOptimizerOptionsSetPreserveBindings(options, true);
  spvOptimizerOptionsSetPreserveSpecConstants(options, true);
  spv_binary output = nullptr;
  const auto result = spvOptimizerRun(optimizer, input.data(), input.size(),
                                     &output, options);
  spvOptimizerOptionsDestroy(options);
  spvOptimizerDestroy(optimizer);
  // Release the optimizer and input before constructing the output validator.
  // The worker owns one complete validation/optimization transaction, and no
  // unvalidated module crosses its output pipe.
  std::vector<uint32_t>().swap(input);
  bool valid = false;
  if (result == SPV_SUCCESS && output) {
    const auto context = spvContextCreate(SPV_ENV_VULKAN_1_4);
    if (context) {
      spv_const_binary_t binary{output->code, output->wordCount};
      spv_diagnostic diagnostic = nullptr;
      valid = spvValidateWithOptions(context, validator, &binary, &diagnostic) ==
              SPV_SUCCESS;
      if (diagnostic) {
        spvDiagnosticPrint(diagnostic);
        spvDiagnosticDestroy(diagnostic);
      }
      spvContextDestroy(context);
    } else {
      std::fputs("could not create output validation context\n", stderr);
    }
  }
  bool written = false;
  if (valid) {
    written = std::fwrite(output->code, sizeof(uint32_t), output->wordCount,
                          stdout) == output->wordCount &&
              std::fflush(stdout) == 0;
  }
  spvBinaryDestroy(output);
  spvValidatorOptionsDestroy(validator);
  return written ? 0 : 1;
}
