# FSR 4.1.2 with AMD SDK 2.4

Zelda uses the signed AMD Vulkan provider on the existing renderer device through the pinned `ffx-vk-linux` bridge. The SDK owns the model, pipelines and history. There is no FSR 3 or captured INT8 provider fallback. The existing preset names remain compatible.

## Stage the provider

Install CMake, a C++20 compiler, Vulkan development headers, SPIR-V Tools and headers, Python 3, OpenSSL and libdrm development headers.

```sh
git clone https://github.com/DuIslingr/ffx-vk-linux.git /tmp/ffx-vk-linux
git -C /tmp/ffx-vk-linux checkout e1d5a415ed78dd5db7c6d00258d06acccb424307
cmake -S /tmp/ffx-vk-linux -B /tmp/ffx-vk-linux-build \
  -DBUILD_TESTING=OFF -DCMAKE_BUILD_TYPE=Release
cmake --build /tmp/ffx-vk-linux-build --target ffx_vk_linux -j
```

Download AMD's [SDK 2.4.0 ZIP](https://github.com/GPUOpen-LibrariesAndSDKs/FidelityFX-SDK/archive/refs/tags/v2.4.0.zip). Place `amd_fidelityfx_loader_vk.dll`, `amd_fidelityfx_upscaler_vk.dll` and the bridge build's `libffx_vk_linux.so` together in the trusted FSR assets directory. The default runner path is `../zelda_pc/build/fsr-sdk`. Zelda calls the bridge's exported SDK API directly.

The checked-in Rust FFI is generated from the pinned bridge headers. To regenerate it, run `bash fsr/sdk/generate-bindings.sh /tmp/ffx-vk-linux > fsr/src/sdk/abi.rs` with bindgen 0.73.2. Normal Rust builds do not need the generator or the SDK headers.

## Radeon qualification

On the RX 9070 XT with RADV 26.3.1, stock RADV does not advertise `VK_NV_cooperative_matrix2`. Set `radv_cooperative_matrix2_nv=true` on the qualification invocation and confirm that the game reports FP8 feature admission. This is a process-level driver option. It does not prove implementation or model selection. Verify the reported 4.1.2 provider, dump the actual shaders using `FFXVK_SHADER_DUMP` into a new private directory, and confirm Float8 and cooperative matrix work on the game dispatch.

The public SDK takes camera scalars on the CPU and may clear additional history on reset. The existing origin submission releases one exact 28-byte camera packet. A pending camera parks only its consumer on the original submission and fault verdict, without a new submission or a synchronous wait inside the recorder. Measure that dependency against the previous GPU-only camera path before accepting the migration. Do not replace the scalars with placeholders.

Use the real Quality route with Vulkan validation. Check camera cuts, temporal stability and slot reuse in gameplay, then compare displayed throughput and GPU time at the same preset. `ZELDA_FSR_METRES_PER_UNIT` defaults to 1 until the original scene scale is established. Frame delta is measured between SDK recordings, not guest simulation ticks. Validate cadence and exposure during the pilot.

## Replay original scene inputs

To capture two consecutive completed Quality epochs, point `ZELDA_NVN_FSR_CAPTURE_DIR` to an existing private absolute directory with mode 0700, set `ZELDA_NVN_FSR_WORLD_INPUTS=1`, and create `arm-world` there during gameplay. Keep the receipts, origin camera and HDR, depth and motion planes private.

```sh
cargo build --locked -p fsr --release --bin sdk-replay
radv_cooperative_matrix2_nv=true target/release/sdk-replay \
  /path/to/fsr-sdk \
  FRAME_MS SHARPNESS METRES_PER_UNIT \
  /path/to/new-private-output-dir \
  /path/to/capture/epoch-N /path/to/capture/epoch-N-plus-one
```

Supply the measured frame delta in milliseconds, the [0,1] sharpening value and the verified scene scale. Replay consumes the captured packed HDR. The live path currently expands the same RGB to RGBA16F before SDK input. The first replay image starts with fresh history. Treat replay wall times as record and submit-to-wait times, not GPU timestamps or game FPS.
