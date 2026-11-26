# SDK 2.4 / FSR 4.1.2 qualification

This is a native Linux SDK qualification path, not a gameplay backend switch. The SDK owns the FSR model, pipeline creation, history and dispatch recording; Zelda only adapts the public API and supplies original scene inputs. No private captured shader assets are needed by this path.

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

## Remaining live cutover

The live renderer currently produces jitter, reset, near/far and other temporal data on the GPU in its ordered camera capture. The public SDK needs host scalar dispatch parameters. Do not insert a synchronous per-frame GPU readback or substitute stale/guessed camera data. Establish an exact CPU-side producer/receipt when available, or a qualified GPU-fed SDK constant/history mechanism, and retain the original camera/depth/motion lineage. Then replace the hand-maintained model, pass reflection/binding, constant packing and history path at SceneGpu; remove the old assets and provider-specific diagnostics only after a real image and timing comparison. Until that cutover the production path remains unchanged.

The bridge and adapter build on Linux, and the Rust adapter/replay compile in an isolated crate with the repository's Ash version (Rust 1.99.1 with the workspace's 1.100 version gate bypassed). The full workspace and actual Radeon dispatch have not been validated.
