The native host executes compiled guest code with Rust-owned memory, scheduling, services and Vulkan rendering. It opens an SDL game window and reads the supplied RomFS. Playability has not yet been verified.

You need prepared ExeFS and RomFS, a matching generated guest library, `totk_xlate`, and the discrete Radeon backend. Game files, generated guest code and FSR weights are not distributed in this repository. Load only trusted guest libraries: they contain native code.

Build the guest library from matching generated sources and the reference runtime headers:

```sh
python3 compiled-guest/tools/build.py \
  --generated /path/to/generated \
  --runtime /path/to/reference/runtime \
  --exefs /path/to/exefs \
  --expected /path/to/expected.json \
  --tick-hz 31250000 \
  --out build/compiled-guest/oot-update.so
```

`--objects /path/to/matching/generated/objects` reuses trusted, matching generated objects instead of recompiling them. The builder never links the reference C host runtime.

Build and run the host from the workspace root:

```sh
ZELDA_AMPERE_INCLUDE=/path/to/reference/runtime/third_party/eglantine \
  cargo build -p host --locked
./target/debug/host /path/to/exefs /path/to/romfs /path/to/fsr411 \
  --translator /path/to/totk_xlate \
  --profile build/profile-rust
```

The host checks the compiled library's ExeFS hashes, module layout and counter rate. It validates all generated image-patch originals before sealing the relocated modules. There is no interpreter fallback. `--native-code` selects another trusted library. Its default is `build/compiled-guest/oot-update.so`.

The default profile is `build/profile-rust`, separate from the C version's saves. Account identity, settings and performance logs belong to that profile. `romfs.bin` may be a link.

Unsupported services, SVCs and NVN operations stop with a named error. Native preemption is cooperative. Tight guest loops without a rendezvous cannot yet be interrupted through the scheduler. FSR must remain disabled until the renderer has a real scene-frame consumer. Supplying its assets does not enable upscaling.
