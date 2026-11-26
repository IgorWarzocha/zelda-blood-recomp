# SDK 2.4 / FSR 4.1.2 qualification

The live SceneGpu renderer uses the official SDK 2.4 / FSR 4.1.2 provider. The previous captured INT8 provider and its hand-maintained inference, binding and history implementation have been removed. The SDK owns the FSR model, pipeline creation, history and dispatch recording; Zelda only adapts the public API and supplies original scene inputs. No private captured shader assets are needed by this path.

## Build

Install CMake, a C++20 compiler, Vulkan development headers, SPIR-V Tools/headers, Python 3, OpenSSL and libdrm development headers (see upstream for the complete dependencies).

```sh
git clone https://github.com/DuIslingr/ffx-vk-linux.git /tmp/ffx-vk-linux
git -C /tmp/ffx-vk-linux checkout e1d5a415ed78dd5db7c6d00258d06acccb424307
cmake -S fsr/sdk -B /tmp/zelda-fsr-sdk-build \
  -DFFXVK_SOURCE_DIR=/tmp/ffx-vk-linux -DCMAKE_BUILD_TYPE=Release
cmake --build /tmp/zelda-fsr-sdk-build --target zelda_fsr_sdk -j
cargo build --locked -p fsr --release --bin sdk-replay
```

Obtain the signed Vulkan loader and upscaler DLLs from [AMD's SDK 2.4.0 release](https://github.com/GPUOpen-LibrariesAndSDKs/FidelityFX-SDK/releases/tag/v2.4.0). Place them in one trusted local directory. DLLs and captured game data are not checked in. The adapter pins the reported upscaler version to 4.1.2 and rejects an FSR 3 fallback. It requests the full hardware model; a version ID and supported FP8 features alone do not prove that the GPU executed FP8.

## Run the game

Put both signed DLLs (`amd_fidelityfx_loader_vk.dll` and `amd_fidelityfx_upscaler_vk.dll`) and both built shared libraries (`libzelda_fsr_sdk.so` and `libffx_vk_linux.so`) in the trusted local `fsr-sdk` directory under the game root. Alternatively set `ZELDA_FSR_SDK_ADAPTER` to the absolute adapter path; its sibling bridge is loaded via RPATH. The existing FSR411 preset/config names remain for compatibility. No captured INT8 assets are needed.

The default official SDK dispatch uses the exact camera packet from the existing origin submission; an incomplete camera receipt parks that consumer instead of blocking a worker or submitting additional GPU work. It is the reference for qualification, not a legacy provider. `ZELDA_FSR_METRES_PER_UNIT` defaults to 1; verify the real scene scale. Live frame delta currently measures elapsed record time, not display or simulation timestamps.

Set `ZELDA_FSR_GPU_CAMERA_EXPERIMENT=1` before startup to use the GPU-resident route. It uses the SDK Vulkan constant-allocation callback via the patched Microsoft ABI bridge and copies temporal fields into SDK-owned dispatch constants on the GPU. This mode allocates no host camera packet and does not wait for camera readback. It is deliberately opt-in and rejects a missing/unrecognised candidate constant block. **It is not qualified for production:** the candidate MLSR layout and host reset-dependent scheduling must be verified against the real signed 4.1.2 provider. A sentinel match is not proof of correctness, especially for derived projection values. Do not silently fall back or enable this mode by default before qualification.

## Qualify actual game inputs

Run the existing Quality capture with a private absolute directory (mode 0700), `ZELDA_NVN_FSR_CAPTURE_DIR` pointing at it and `ZELDA_NVN_FSR_WORLD_INPUTS=1`. Arm via `touch "$ZELDA_NVN_FSR_CAPTURE_DIR/arm-world"` during gameplay; capture two consecutive completed epochs. Each needs its receipt, original camera, HDR, captured D32 depth and RG16F motion plane. The replay checks these receipts and derives near/far/FOV from the original camera, uses the recorded jitter/reset, and refuses non-consecutive frames. A new SDK context starts with a reset.

```sh
FFXVK_DEBUG=1 target/release/sdk-replay \
  /tmp/zelda-fsr-sdk-build/lib/libzelda_fsr_sdk.so \
  /path/to/sdk-dlls \
  FRAME_MS SHARPNESS METRES_PER_UNIT \
  /path/to/new-private-output-dir \
  /path/to/capture/epoch-N /path/to/capture/epoch-N-plus-one
```

Supply measured frame delta in milliseconds, the game sharpening value in [0,1], and the scene's verified metres-per-unit scale; these are explicit because they are not in the existing receipt. The tool prints CPU record and record/submit/wait wall time separately. The latter is not a GPU timestamp or a live FPS measurement. Inspect output against the corresponding `fsr.raw` and real scene. The fresh history and any differing HDR/temporal assumptions limit direct pixel equivalence.

Use an empty existing private directory with `FFXVK_SHADER_DUMP` to inspect the installed shader SPIR-V locally. On RX 9070 XT, qualify Float8EXT/cooperative-matrix instructions, validation, two-frame output/history, and actual GPU time before claiming FP8 or performance. The FP8 device feature chain is based on the public Vulkan headers and the [RX 9070 XT reference bridge](https://github.com/SemiRealProductions/FSR4-Vulkan-Bridge).

## Radeon qualification gate

1. Build the full workspace using the repository toolchain; run the reference official SDK path with Vulkan validation and establish correct motion, projection, exposure and history. Test repeated resize/context recreation, slot wrap and camera cuts.
2. Run the replay command above twice on identical consecutive captures, using a fresh private output directory for each and `ZELDA_FSR_GPU_CAMERA_EXPERIMENT=1` for the second run. Include camera cuts and changed jitter, FOV and near/far. Compare per-frame images, not just success codes. Repeat in live gameplay.
3. Inspect the actual SDK callback layout and shader reflection on RDNA4. The candidate 104-byte block overlays jitter/reset/previous exposure; the signed provider may derive additional projection constants or schedule history clear/reset work on the CPU. If so, finish the bridge at the actual affected constant/resource boundary before enabling GPU mode by default. Do not replace those values with guesses or force history reset every frame.
4. Confirm actual FP8 shader selection using the local shader dump, measure GPU timestamps and CPU submission cost, then remove the host packet reference path if the GPU mode passes. No per-frame blocking wait, stale camera or FSR3/legacy fallback is acceptable.

## Verification so far

On Linux: the pinned bridge, patched ABI and adapter build; the isolated Rust crate and replay type-check; two camera packet tests pass; camera shader compiles and validates; the real Vulkan scene sources type-check against an isolated stand-in for unrelated renderer APIs. The actual signed SDK loads on Intel Vulkan but cannot expose FSR4 there (FSR3 and FSR2 are rejected). Full private-workspace compilation, actual Radeon dispatch, the callback's real FSR4 layout, image equivalence and performance remain unverified. The available Rust compiler was 1.99.1; isolated checks bypassed the workspace's 1.100 gate.
