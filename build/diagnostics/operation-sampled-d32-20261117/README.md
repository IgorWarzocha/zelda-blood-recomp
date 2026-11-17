# Selected-operation sampled D32 capture

Source commit: `f453e67caa3690722e696b548a3944f22f470262`
Base: `99edc6ce9706caed440d2d1d7c376bdacc422e0a`
PR: https://github.com/IgorWarzocha/zelda-rust-recomp/pull/208

This checkpoint extends an existing diagnostic capture. It has not been built or exercised in a new capture. The integrating owner will validate it against a real selected operation.

## Missing evidence

The completed Run25b fog capture retained a sampled D32 binding at image 1088354, recording generation 634679, guest serial 28739. The same draw's depth attachment had serial 29137. The sampled plane was omitted by the color-only selector; capturing the attachment would answer a different question. These historical identities document the gap and are not selectors in the implementation.

The authenticated prior inventory and its limits are published at commit `23343141b885a622e42c5adcf71749e1fae295e8`, under `build/diagnostics/retained-depth-boundary-20261117`. Existing R32 color planes belong to different owners and do not establish the missing D32 distribution or clear/copy ordering.

## Change and authority

Only `CaptureProducer::from_operation` selects `OperationSampled`. It admits native D32 when the guest format information, actual native storage and retained native view all agree on D32_SFLOAT, the view aspect is DEPTH alone, conversion is None, and the existing single-sample 2D/2D-array geometry and absolute view bounds pass. D24 conversion, stencil, packed depth/stencil, 3D and multisample inputs remain ineligible.

The request uses the qualified retained view's aspect and the same image/generation captured from the admitted binding. Presented-image ancestry explicitly uses ColorOnly; the selected operation's color attachment zero target also keeps its existing ColorOnly validation.

The existing Vulkan readback owner already supports D32 DEPTH with four bytes per texel. It checks the actual image format/aspect, TRANSFER_SRC usage, initialized aspect at the requested mip/layer, nonzero extent and checked staging geometry. COPY reads are ordered through the existing resource ledger. Private storage is retained by the recorded/submitted readback owner.

Operation inputs are copied before the selected draw. The existing completion path binds the private tickets to their actual submitted batch, waits for the post-operation ticket, validates older shader-storage faults, and checks output generation and byte counts before publishing CPU-visible payloads. A recording generation is not itself a physical completion proof.

## Budgets and meaning

The change retains the existing limits of eight input generations, 256 planes and a shared 64 MiB raw budget. Each 2D mip/layer D32 subresource is one plane. Unsupported, changed, unavailable and over-budget inputs remain explicit; there is no hardcoded priority for depth.

For the old fog inventory, a 1920 × 1080 D32 plane is 8,294,400 bytes. Adding it to the prior target pair and six copied inputs would total 46,143,488 bytes. A later operation has its own actual inventory and can still exceed a cap.

Metadata labels the exact native D32 storage and selected policy. Raw bytes do not apply filtering, comparison sampling, swizzles, depth reconstruction or numerical normalization. A copied bound alternative is not proof of an executed descriptor, LOD, layer or pixel contribution.

Frame capture already disables persistent exact-owner image sharing from startup. This diagnostic route cannot establish normal rendering throughput or normal alias behavior.

## Validation status

The owner read all changed code and its existing selection, native copy and physical/fault completion dependencies. Rustfmt and `git diff --check` passed. Every changed handwritten Rust file remains below 500 lines. No synthetic input, test, compiler, build, game, GPU operation or new capture was invoked.

`ownership.json` records the exact source hashes, guards, unchanged owners, historical input boundary and proposed actual validation. No private image, shader, SPIR-V or constant-buffer payload is included.
