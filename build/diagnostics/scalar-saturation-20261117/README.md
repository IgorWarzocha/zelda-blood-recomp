# Scalar saturation from captured forest shaders

The captured fog and model fragment products use FClamp for guest scalar SAT. FClamp does not define the required NaN-to-positive-zero result. Source commit `caff53c6173b682cbe399e1475fff2a00d17fccd` replaces only that saturation expression with NMax(value, +0), then NMin(result, 1).

## Actual input and product evidence

The inspector authenticates both native-source and original-store identities. It uses the instruction end at control byte 0x38, as `program::decode` does. It excludes the 0x80 graphics header, alignment padding and embedded constant tail.

| Captured source | Original scalar SAT sites | FClamp in existing captured SPIR-V |
| --- | ---: | ---: |
| Fog vertex edb66d26 | 0 | 0 |
| Fog fragment 8f339d2a | 21 | 21 |
| Model vertex 3cf92f04 | 0 | 0 |
| Model fragment ddf95542 | 77 | 77 |
| Full-HDR effect vertex cc379c26 | 5 | Not inspected as a captured product |
| Full-HDR effect fragment 89c48251 | 31 | Not inspected as a captured product |

The fog fragment contains FFMA.SAT at native offsets 0x220 and 0x230, FMUL.SAT at 0x680, and FADD.SAT at 0x830. These all encode SAT in bit 77. The complete bounded site list, opcode and source identities are in [captured-proof.json](captured-proof.json).

The actual fog fragment SPIR-V is 99,908 bytes with SHA256 `2622b5de21ed6d9ad4a35da82d80c5a20ce9f3e778f0fd9532619d6e831232ee`. The model fragment is 261,528 bytes with SHA256 `773e67c4343374d55bd8846bc34a35c9fd72d41a0243de1fa01bb22431d43644`. The associated operation captures report physical and fault validation complete.

This proves that the old lowering reached real captured products. It does not prove that any particular saturation site received NaN, contributed pixels, or first brightened the forest. The earlier model operation changed no target pixels. The late fog target was finite before and after the selected operation.

## Compiler and reference scope

The sole `Gen::alu` caller is `emit/instructions.rs`. Its arithmetic branch uses `self.float_ty`, initialized by `Module::type_float` as F32. The new sequence remains after arithmetic, scale and existing flush handling. It uses the same operation order as `native_half_saturate`. It does not clamp unsaturated arithmetic, texture results or final outputs.

Native FMNMX is separate. All four opcodes 0x209, 0x809, 0xa09 and 0xc09 return `Inst::Native` before the legacy `float_minmax` match. Their actual emitter already uses NMin and NMax, including separate propagation for the .NAN bit. The old Alu::FMin/FMax arm is not changed.

The shared floating operand decoder matches the checked-out references for register, constant, uniform and literal forms. Source absolute value precedes negation. The audit found no additional discarded abs/neg modifier at that shared boundary in the selected sources. The receipt also records nondefault FMUL rounding fields in the model and effect sources. Rounding behavior is outside this saturation patch.

[reference-and-owners.json](reference-and-owners.json) pins the local Hookshot, Longshot and Lichii revisions, file hashes, selected lines, compiler source blobs and primary contract links. NVIDIA specifies NaN-to-positive-zero SAT. Khronos defines NMin and NMax to choose the number when exactly one input is NaN. Each checked-out reference backend uses NMax with zero followed by NMin with one.

## Reproduce this bounded metadata inspection

Run from this persistent worktree:

```sh
python3 build/diagnostics/scalar-saturation-20261117/inspect_captured_saturation.py \
  --source-store /home/igorw/Documents/zelda-rust/build/profile-rust/shader-cache/native-source \
  --integration /home/igorw/Documents/zelda-worktrees/forest-runtime-image-integration-20261116 \
  --output build/diagnostics/scalar-saturation-20261117/captured-proof.json
```

The inspector reads six existing originals and four existing SPIR-V files. It does not compile, execute or synthesize a shader. Private source bytes, constant buffers, images and SPIR-V remain outside the receipt.

Source formatting and diff checks pass. The changed Rust file has 387 lines. The corrected compiler has not been built or exercised by this agent. Root owns the combined build and actual runtime acceptance. No FPS or correct-forest claim is made.
