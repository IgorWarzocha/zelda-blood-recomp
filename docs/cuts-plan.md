# Codebase Simplification and Cuts Plan

> **How to use this document in a fresh session**
> Read `AGENTS.md` and `tools/AGENTS.md` first, then follow the commits in order below. Each commit is self-contained, names the exact files to change or remove, defines its acceptance gate, and must update the [Completed Cuts Ledger](#completed-cuts-ledger) with measured numbers before moving on. Never bundle multiple cuts into one commit, and never start Phase 2 deletions until Phase 1 (`ZELDA_BACKEND=direct`) passes the full Forest visual and FPS gate.

---

## 1. Context and Baseline (Wave 21B, commit `6719eab1d`)

The repository currently holds **337,524 LOC** across 1,295 Rust files and 86 Python files. Nearly half (`~162k LOC`) is the NVN-to-Vulkan translation and memory-coherency stack (`host/src/graphics/` 89.1k, `nvn/` 63.5k, `memory/src/host/` 9.0k). Waves 11–21B added ~25,000 net LOC while Forest stayed at **27.7–32.1 FPS**.

Baseline capture: `build/diagnostics/20261207T040330.928965Z-performance/` (OOT Switch 2 recompilation, Kokiri Forest + 360° pan):

- **FPS**: `27.71 FPS` untraced 60s avg (`23.16 FPS` 360° pan, `23.29 FPS` traced).
- **CPU burn (`perf.data`)**:
  - `68.5%` in 12 `nvn-record-*` workers (`198.2 ms/f` aggregate: `171.7 ms/f` building throwaway `AliasPoints`/`Publication`/`PhysicalInputs` graphs, only `24.6 ms/f` recording Vulkan).
  - `5.5%` saturating the single serial `nvn-queue-progr` thread (`25.2 ms/f`, `83.6%` inside `guest_memory`/`aliases`, of which `98.2%` is bookkeeping and only `1.8%` emits transfers).
  - `7.8%` across two dedicated destructor threads (`nvn-retired-dro` `4.1%` + `nvn-reclaim` `3.7%`) plus `9.5–10.3%` leaf CPU in `libjemalloc`.
  - Actual recompiled OOT game (`oot-rust-native.so`) is ~13–15%; `libvulkan_radeon.so` is `1.7–1.9%`.
- **GPU (RX 9070 XT / RADV GFX1201, Vulkan 1.4.363)**: `18.06 ms/f` busy, `21.79 ms/f` bubbles (`55.7%` utilization), `14.0` submits/f, `125.8` render passes/f (`48.2` command cuts, `24.9` unhoisted buffer cuts, `14.8` query cuts, `12.9` submit-boundary cuts), `1,985.6` `PRECISE` occlusion queries/f (`SamplePolicy::Binary` = `0/f`), `663.6` barriers/f.
- **Memory**: `17.68 GB` peak cgroup RAM, `14.56 GB` GPU (`7.79 GB` VRAM + `6.76 GB` GTT). Root causes:
  - `/dev/udmabuf` exports whole multi-GB sparsely-touched `memfd` pools (`vk/src/gpu/logical/dma_buf/payload.rs:78`), eagerly faulting and pinning `5.71 GB` of untouched pages in `shmem`/GTT by the title screen.
  - `MAX_HOST_IMPORT_BOS = 192` (`nvn/src/allocation/host_import.rs`) saturates during Forest load, spilling all later CPU pools into ReBAR VRAM (`+4.8 GB` VRAM).
- **Modern GPU path is already enabled**: buffers already use BDA + 1-level sparse GPU page table (`nvn/src/page_table.rs`); textures/samplers already use `VK_EXT_descriptor_heap` (`vk/src/gpu/descriptor_heap.rs`) with permanent `VK_IMAGE_LAYOUT_GENERAL`; Vulkan 1.4.363 already enables `dynamic_rendering`, `synchronization2`, `extended_dynamic_state3` (all states), `vertex_input_dynamic_state`, `graphics_pipeline_library`, `null_descriptor`, `conditional_rendering`, `host_query_reset`, `maintenance8`, ReBAR, and `udmabuf`.

---

## 2. OOT Invariants That Must Survive Every Cut

Every item below is verified active in OOT (`oot-update`, not TotK/Bananza — ignore inherited `TOTK_*`/`DKB_` naming):

1. **Real VRAM texture aliasing (~39.5 transfers/f in Forest)**:
   - Same-layout `vkCmdCopyImage` aliases (`D32_SFLOAT ↔ R32_*`, `D16_UNORM ↔ R16_*`, transient RT pool reuse).
   - Incompatible-layout / sub-slice image↔image aliases (confirmed via `ZELDA_LOG_ALIAS_BRIDGES=1` in `20261207T110553.382653Z-performance/game.err:838`: `B10G11R11` sub-mip/slice `"layout"` and `"addr"` aliases; zero raw-SSBO↔image bridges). Keep stripped GOB tile/detile compute (`nvn/src/tiling/`).
   - One-time compressed uploads and ASTC LDR → BC7 GPU transcoding (`nvn/src/astc/`, 1.7k LOC — keep intact).
2. **Dynamic CPU-repainted pitch-linear R8 glyph/text atlases**: repainted in-place in guest RAM and flushed via `nvnMemoryPoolFlushMappedRange`. Flushes must mark overlapping live textures `cpu_dirty` for direct zero-copy re-upload.
3. **Deferred NVN bindings (`*Deferred`)**: guest pointers passed to `nvnCommandBufferBind*Deferred` cannot be dereferenced until `nvnQueueSubmitCommands`.
4. **Six-queue bidirectional `SignalEvent`/`WaitEvent` graph**: Queue 1 (graphics) and Queue 2 (async compute) ping-pong 19 event words every frame (`SET`/`ADD`, `EQUAL`/`GEQUAL_WRAP`), plus Queues 3–6 sync lists and CPU `nvnEventSignal`/`nvnEventGetValue`. Submission must never deadlock by stalling a signaling queue behind a waiting queue.
5. **Command buffer memory accounting & concurrency**: `AddCommandMemory`, `AddControlMemory`, refill callbacks (`defer_retry`), `CallCommands`/`CopyCommands` nesting, and concurrent multi-thread recording with no global GPU lock.
6. **40-bit guest GPU VA & `nvnMemoryPoolMapVirtual`**: keep `nvn/src/page_table.rs` (624 LOC) and 64 KiB virtual pool page mapping.
7. **Bindless SPIR-V & query contracts**:
   - 1-layer `2D` TICs sampled as `2D_ARRAY`; `TXQ` dimension queries; texel buffer swizzle; float vs. integer custom sampler border colors (keep `nvn/src/descriptor/sampler.rs` deduplication for RADV's 4096 cap); NVN wrap modes `0`/`2`/`4`.
   - Occlusion query 16-byte `{ u64 count, u64 timestamp }` stride (`addr` vs `addr + 16`), and the Vulkan rule that `VK_EXT_conditional_rendering` does not gate `vkCmdCopyBuffer`/`vkCmdFillBuffer`.
8. **Active non-graphics subsystems — DO NOT CUT**:
   - `audio/src/av1_ffmpeg/` & `audio/src/av1_worker.rs` (OOT movies use `libavcodec-vulkan` AV1 → NV12).
   - `ampere-spirv/src/emit/flow/` (Wave 17B structured compute CFG, `-7.2 ms` GPU).
   - `compiled-guest/src/{lease_service,recorder_service}.rs` (active guest-callback host services).
   - `native_window/` (`MAILBOX`), `vi.rs`, `native_scene/` + `nvn/src/scene/` + `fsr/` (FSR 4.1.2).

---

## 3. Session Workflow, Commands, and Stop Rules

### Before Commit 1 (once)
```sh
git tag -a legacy-nvn-v1 -m "Last untouched commit before direct-NVN simplification cuts"
```

### Standard Validation Loop (via Herdr, never shell sleep/poll)
1. **Build + Forest capture**:
   ```sh
   hc run --bg -- python3 tools/profile_causal.py --forest --build -- --pan-360
   hc wait <task-id>
   ```
   (For quick smoke checks without perf sampling, use `python3 tools/run-game.py --build --private-display --seconds 125 performance`.)
2. **Analyze**:
   ```sh
   LATEST=$(ls -dt build/diagnostics/*-performance | head -n 1)
   python3 tools/analyze_run.py "$LATEST"
   ```
3. **Visual check**: Inspect `$LATEST/window-201.webp` (or latest gameplay `window-*.webp`) against `build/references/` before accepting any rendering change. Check `pgrep -af 'target/release/host|run-game.py'` is clean if any run was killed.
4. **Commit hygiene**:
   - Stage only owned paths (`git commit --only ...`), never build artifacts.
   - Use the exact commit title prefix (`cut(<scope>): ...` or `direct(<scope>): ...`).
   - Update the [Completed Cuts Ledger](#completed-cuts-ledger) in this file in the same commit (or an immediate follow-up line) with SHA, LOC delta, FPS, GPU busy ms/f, GPU VRAM+GTT GB, and diagnostic dir.

### Stop / Escalation Rules (for any session executing this plan)
Stop and report to Igor instead of improvising workarounds if:
- Any Phase 0 or Phase 2 cut breaks visuals, introduces live shader compiles (`stage_compiles > 0` or `live_pso > 0`), or regresses untraced Forest FPS by `> 2%`.
- Any pruned stub fires during title, movie, loading, or Forest gameplay.
- Phase 1 (`ZELDA_BACKEND=direct`) hits a GPU time regression (e.g., from explicit gradients under runtime `tsc_policy`) that exceeds `1.5 ms/f` — measure and report before moving to Phase 2.

---

## 4. Sequenced Commit Plan

### Phase 0 — Immediate Zero-Risk Dead Code Cuts (In-Place)

Land these first while the current stack is untouched. Each is small, isolated, and independently verifiable.

#### Commit 1: `cut(nvn): remove dead program tapes, DGC generated commands, null_slot & tiling repair`
- **Remove**:
  - `nvn/src/program/tapes/` (~1,850 LOC) — `0%` reuse in Forest (`reused=true: 0`).
  - `nvn/src/generated/` (~1,344 LOC) — DGC disabled (`generated_commands=0`).
  - `nvn/src/null_slot/` (~138 LOC) — redundant with `VK_EXT_robustness2` `null_descriptor`.
  - `nvn/src/tiling/repair.rs` (~460 LOC) — verify zero live callers via `rg` before removing. **Kept:** `rg` found live `DepthRepair` callers in the D32 alias path (`aliases/copies.rs`, `tiling/mod.rs`).
- **Also prune**: dead call sites/wiring into those 4 modules in `nvn/src/program/`, `nvn/src/device/`, `host/src/graphics/`.
- **Expected delta**: `-3,500 to -4,000 LOC`.
- **Gate**: Build + Forest capture; zero visual/FPS regression; `stage_compiles=0`.

#### Commit 2: `cut(graphics): drop duplicate GFX12 storage_surface VkImage split`
- **Root cause verified in Mesa RADV**:
  - `~/Server/Frameworks/mesa/src/amd/vulkan/radv_image.c:667` skips `radv_use_dcc_for_image_early` on `GFX12`.
  - `~/Server/Frameworks/mesa/src/amd/common/ac_surface.c:314` returns `true` unconditionally for `ac_surface_supports_dcc_image_stores` on `GFX12`.
  - `radv_image.c:153` returns `true` unconditionally for `radv_are_formats_dcc_compatible` on `GFX12`.
  - Only caveat: 3D color RTs (`radv_image.c:615`) use `RADEON_SURF_VIEW_3D_AS_2D_ARRAY` only when `!STORAGE_BIT`.
- **Change**: In `host/src/graphics/guest_memory/texture/image.rs:389-427` and `image/detached.rs`, always include `VK_IMAGE_USAGE_STORAGE_BIT` on 1-sample non-3D color render targets and remove the separate `storage_surface: Option<nvn::Surface>` duplicate `VkImage` path.
- **Expected delta**: `-400 LOC`, fewer `direct_replica` `vkCmdCopyImage`s per frame, lower VRAM.
- **Gate**: Forest FPS + GPU busy ms/f (verify no DCC regression) + pixel check against Switch 2 reference.
- **Reverted.** `8534559ef` set `STORAGE` on 1-sample non-3D color images (keeping `storage_surface`, `+28` net LOC) and folded that bit into the share key; `b90b2228d` reverted it. Even though GFX12 keeps DCC on image stores, Mesa RADV (`radv_cmd_buffer.c:8146`, `8230`) skips `AC_BARRIER_SYNC_AND_INV_CB` on `COLOR_ATTACHMENT_READ` barriers only when `VK_IMAGE_USAGE_STORAGE_BIT` is absent, and unifying `surface`/`storage_surface` identities tripped `nvn/src/program/rendering.rs:189` (`image-dependency` cuts `2.9/f → 4.2–6.0/f`):
  - `20261207T114846.191454Z-performance`: 28.63 FPS, pan 21.07, GPU busy 19.01 ms, VRAM+GTT 13.94 GB, image-dependency cuts 6.0/f, `rp_cont` 2452.
  - `20261207T120045.450923Z-performance`: 28.44 FPS, pan 18.66, GPU busy 19.43 ms, VRAM+GTT 13.57 GB, image-dependency cuts 4.2/f, `rp_cont` 2435.
  - Commit 1 reference: 30.77 FPS, pan 23.79, GPU busy 18.87 ms, VRAM+GTT 13.82 GB, image-dependency cuts 2.9/f. Keep reverted; in Commit 5 only set `STORAGE_BIT` on textures actually used as storage images.

#### Commit 3: `cut(tools): remove obsolete server-offload preparation brokers and unreferenced scripts`
- **Remove**:
  - `tools/server_preparation*.py`, `tools/server_producer.py`, `tools/server_verified_files.py` (9 files, ~2,000 LOC) — superseded by local prewarm (`eda7f8a32`).
  - Unreferenced scripts verified by `rg` across `tools/`, `tools/diagnostics/` (e.g. `_gamescope_capture.py`), `ampere-spirv/tools/coverage.py`, `ampere-spirv/benchmark-offsets.py`.
  - Verify `compiled-guest/src/hot_text*` and `compiled-guest/tools/emit_hot_text.py` (~430 LOC, `hot_rx_sidecar: null`) have no required callers; remove if clean.
- **Expected delta**: `-2,500 to -4,000 LOC`.
- **Gate**: Confirm `tools/run-game.py`, `tools/profile_causal.py`, `tools/analyze_run.py`, and `tools/prepare-shaders-offline.py` still work cleanly.
- **Completed in two commits (`969c3c058` + follow-up)**:
  - `969c3c058` (−243 LOC): removed unreferenced `tools/diagnostics/_gamescope_capture.py`, `ampere-spirv/tools/coverage.py`, `ampere-spirv/benchmark-offsets.py`, `compiled-guest/tools/emit_hot_text.py`.
  - Follow-up cut (−2,400 LOC): removed all 12 obsolete server-offload / legacy offline-shader-UI scripts (`tools/server_preparation*.py`, `tools/server_producer.py`, `tools/server_verified_files.py`, `tools/prepare-shaders-offline.py`, `tools/offline_preparation_{progress,ui}.py`, fully superseded by `tools/run_prewarm.py` and `tools/prepare-pipelines-offline.py` from `eda7f8a32`) and extracted the 150-line `tools/native_cache_helpers.py` for `tools/prune-shader-generation.py` and `tools/diagnostics/compile_route_shader_delta.py`.
  - **Kept** `compiled-guest/src/hot_text*` (729 LOC): live consumer in `host/src/loader.rs`.
  - **Gate passed** with no runtime rebuild: `py_compile` + `--help` exit 0 on `run-game.py`, `prepare-pipelines-offline.py`, `profile_causal.py`, `analyze_run.py`, `prune-shader-generation.py`, and `diagnostics/compile_route_shader_delta.py`.

---

### Phase 1 — Direct Backend Bring-Up (Clean-Slate Alongside Legacy)

Build the replacement backend behind `ZELDA_BACKEND=direct` (default remains legacy until Commit 6 passes acceptance). Reuse `vk/`, `ampere-spirv/`, `nvn/{page_table,astc,pipeline,scene,descriptor/sampler}`, `native_window/`, `vi.rs`, and `fsr/`. Keep new direct code cleanly grouped (e.g. `host/src/graphics/direct/` + minimal `nvn` helpers) so Phase 2 can delete legacy directories cleanly.

#### Commit 4: `direct(shaders): global direct VK_EXT_descriptor_heap ABI v5 with tic_meta and tsc_policy`
- **Current state**: `ABI_VERSION = 4` (`ampere-spirv/src/interface.rs`) already uses BDA for all buffers (`RootState` + 64 B push constants + 1-level GPU page table) and `VK_EXT_descriptor_heap` (`vk/src/gpu/descriptor_heap/mapping.rs`), but double-indirects through per-material `ImageMapSlice` + `VK_DESCRIPTOR_MAPPING_SOURCE_HEAP_WITH_INDIRECT_INDEX_ARRAY_EXT`.
- **Implementation**:
  - Bump to `ABI_VERSION = 5` (selectable or unified once verified; keep ABI v4 only if needed for A/B comparison during Phase 1).
  - Map fixed typed `OpTypeImage` runtime arrays (`2D_f32/u32/i32/depth`, `2DArray`, `3D`, `Cube`, `CubeArray`, `1D`, `2DMS`, `Buffer`, `Storage*`, `StorageR32ui/i` for atomics) directly onto the same global resource heap range via `VK_DESCRIPTOR_MAPPING_SOURCE_HEAP_WITH_CONSTANT_OFFSET_EXT` / `PUSH_INDEX` (all RADV image descriptors share identical `props.image_size`).
  - Index directly by `tic_id = handle & 0xfffff` and `tsc_id = handle >> 20` plus per-pool base offset in `RootState`.
  - Emit GPU sideband reads:
    - `tic_meta[tic_id]` (16 B/TIC): scalar type tag, `TXQ` `[width, height, depth_or_layers, levels]`, texel-buffer 4×3-bit swizzle, valid bit.
    - `tsc_policy[tsc_id]` (4 B/TSC): NVN wrap modes `0`/`2`/`4`.
    - Handle 1-layer `2D` sampled as `2D_ARRAY` via a parallel `2D_ARRAY` heap slice (`heap_2d_array_base + tic_id * image_size`) and float/int custom border colors via 2 sampler slots per `tsc_id` (`2*tsc + 0` float, `2*tsc + 1` int).
  - Unify GPL layouts (`nvn/src/pipeline/gpl.rs`) and `shader-prep/` onto this single fixed global layout (eliminating `CanonicalSampledLayout`, `MixedSampled`, `SplitSampledSlots`).
- **RDNA 4 check**: Benchmark `OpImageSampleImplicitLod` vs explicit `OpDPdx`/`OpDPdy` under runtime `tsc_policy` (prefer guarding `OpImageSampleImplicitLod` on the common non-wrap-4 path if explicit gradients add GPU cost).
- **Gate**: Offline shader prewarm completes cleanly under ABI v5 with zero live compiles.

#### Commit 5: `direct(memory): chunked zero-copy udmabuf pools and flat per-pool image alias registry`
- **Implementation**:
  - Replace per-pool whole-slice `UDMABUF_CREATE` (`nvn/src/allocation/host_import.rs`, `vk/src/gpu/logical/dma_buf/payload.rs`) with coalesced, demand-chunked `udmabuf` slabs (removing both the `MAX_HOST_IMPORT_BOS = 192` ReBAR fallback spill, the `320 KiB` floor that stranded the 45 KiB boot pool, and the `5.71 GB` eager pinning of untouched `memfd` pages).
  - Keep `nvn/src/page_table.rs` (624 LOC) and 64 KiB `nvnMemoryPoolMapVirtual` resolution to `(physical_pool, physical_offset)`.
  - Eagerly realize registered textures at `nvnTexturePoolRegisterTexture` / `CopyBufferToTexture` / dirty `FlushMappedRange` (running `nvn/src/astc/` for ASTC LDR and stripped GOB compute for tiled CPU bytes) and write descriptors + `tic_meta` directly into the global heap (pre-filled with RADV `nullDescriptor` for unregistered slots).
  - Maintain a **flat per-pool list of live GPU-writable `VkImage`s** (~100–180 total). Check overlaps **only** on RT bind, storage-image bind, image copy, or `nvnMemoryPoolFlushMappedRange` — **never** on raw UBO/VBO/IBO/SSBO accesses.
    - Same layout + compatible format (`maintenance8` D32↔R32 / D16↔R16): `vkCmdCopyImage`.
    - Incompatible layout / sub-slice (e.g. `B10G11R11` sub-mip/slice): stripped GOB tile/detile compute (`nvn/src/tiling/`).
    - `nvnMemoryPoolFlushMappedRange`: mark overlapping live textures `cpu_dirty` (covers dynamic CPU-repainted R8 glyph atlases).
  - Zero `userfaultfd` GPU guards: GPU→CPU visibility uses `HOST_READ` barriers + timeline waits on `nvnSyncWait`, `nvnQueueFinish`, and `nvnMemoryPoolInvalidateMappedRange`.
- **Gate**: Memory footprint drops sharply from `14.6 GB` GPU / `17.6 GB` RAM; load-time ASTC/compressed textures, R8 glyphs, and Forest RT aliases render cleanly.

#### Commit 6: `direct(commands): flat POD command capture and 1-stage direct VkCommandBuffer recording`
- **Implementation**:
  - Guest `nvnCommandBuffer*` appends compact POD tokens directly into a per-command-buffer flat ring (zero `Arc`, zero `SmallVec`, zero global lock, zero destructor thread). Preserve `AddCommandMemory`/`AddControlMemory`, refill callbacks (`defer_retry`), and `CallCommands`/`CopyCommands`.
  - At `nvnQueueSubmitCommands`:
    - Dereference `*Deferred` bindings.
    - Schedule the 6 logical NVN queues around cross-queue `SignalEvent`/`WaitEvent` edges (`SET`/`ADD`, `EQUAL`/`GEQUAL_WRAP`) — either splitting submits at cross-queue edges or running Queue 2 on RADV's async compute queue with timeline semaphores so Queue 1 ↔ Queue 2 never deadlocks.
    - Walk the flat POD stream **once** and emit `vkCmd*` directly into `VkCommandBuffer` using `dynamic_rendering` (lightweight active-RP tracker), `extended_dynamic_state3`, `vertex_input_dynamic_state`, GPL fast-linked pipelines, and bump-allocated per-frame ReBAR ring buffers for `RootState` + small inline UBO updates (`vkCmdPushDataEXT`).
    - Assign `SamplePolicy::Binary` (non-`PRECISE`) for predicate-only occlusion queries, respect the 16-byte `{ count, timestamp }` stride, and handle the `VK_EXT_conditional_rendering` copy/fill quirk.
    - Batch naturally to ~2–4 submits/f instead of 14 artificial watermark submits/f, cutting RP splits (`126 → ~55–65`) and barriers (`663 → <150`).
  - Wire `native_window/` (`MAILBOX`), `vi.rs`, `native_scene/` (FSR 4.1.2), and AV1 movie output directly.
- **Gate (Phase 1 Acceptance)**:
  - Full title → movie → Forest → 360° pan under `ZELDA_BACKEND=direct`.
  - Pixel verification (`window-*.webp` + short video clip) matches Switch 2 references and legacy oracle with zero regressions.
  - Zero live compiles (`stage_compiles=0`, `live_pso=0`).
  - Decisive win over Wave 21B baseline (`27.7 FPS` Forest, `23.2 FPS` pan, `18.1 ms` GPU, `14.6 GB` GPU mem, `17.6 GB` peak RAM).

---

### Phase 2 — Legacy Demolition (One Clean Commit per Removed Subsystem)

Only start Phase 2 after Commit 6 passes the Phase 1 Acceptance gate. Make `direct` the sole backend, then remove each legacy subsystem in its own commit so git history remains cleanly searchable.

#### Commit 7: `cut(shaders): remove legacy CPU shader qualification, packet publication & descriptor catalogues`
- **Remove**:
  - `host/src/graphics/guest_shaders/resident/{qualification*,material*,cache,publication*}` (~8,800 LOC)
  - `host/src/graphics/guest_shaders/descriptors*` (3,463 LOC)
  - `host/src/graphics/guest_shaders/stages/{materials*,template*}` (~4,400 LOC)
  - `nvn/src/descriptor/{material*,heap*,layout*}` (~3,500 LOC; keep `sampler.rs`)
  - `ampere-spirv/src/interface/images/{canonical,generic,runtime}*` & `emit/native/images/{lookup,runtime,cache}*` (~1,500 LOC)
  - `vk/src/gpu/game/graphics/retained_heap/{indexed,array,binding_array,product,snapshot}*` (~1,000 LOC)
- **Expected delta**: `-21,000 to -23,000 LOC`.
- **Gate**: Build + Forest capture matches Commit 6.

#### Commit 8: `cut(memory): remove legacy alias theorem prover, shadowed coherency, raw_words & uffd guards`
- **Remove**:
  - `host/src/graphics/guest_memory/residency/aliases*` (9,943 LOC)
  - `host/src/graphics/guest_memory/residency/intervals*` (2,628 LOC)
  - `host/src/graphics/guest_memory/raw_words*` (1,774 LOC)
  - `host/src/graphics/guest_memory/coherency*` (~7,200 LOC)
  - `host/src/graphics/guest_memory/predicate.rs` (738 LOC) & COW `sampled_history` (~800 LOC)
  - `memory/src/host/{guard*,cpu_watch*,synchronous*,native_watch*}` (~6,800 LOC; keep canonical `memfd` mapping, `cpu_io`, `protect`)
  - `nvn/src/physical*` (2,179 LOC)
  - Unused `nvn/src/tiling/{islands,window,capture,seed}*` (~2,400 LOC; keep core GOB tile/detile kernel)
- **Expected delta**: `-34,000 to -36,000 LOC`.
- **Gate**: Build + Forest capture matches Commit 6.

#### Commit 9: `cut(commands): remove legacy 5-IR guest_commands, nvn/program, nvn/execute & worker pools`
- **Remove**:
  - `nvn/src/program*` (~14,300 remaining LOC)
  - `nvn/src/execute*` (3,955 LOC)
  - Legacy `host/src/graphics/guest_commands/{list*,render*,schedule*,queue*,buffer*,bindings*,worker*}` (~18,000 LOC)
  - Legacy `nvn-record-0..11`, `nvn-prepare-q*`, `nvn-retired-dro`, and `nvn-reclaim` thread pools
  - Remove `ZELDA_BACKEND` switch now that `direct` is the sole backend.
- **Expected delta**: `-36,000 to -40,000 LOC`.
- **Gate**: Full Forest + 360° pan capture + pixel & video check.

#### Commit 10: `cut(nvn-abi): prune unreferenced NVN/DLSS/RT proc tables and inherited DKB/unused stubs`
- **Change**:
  - Replace the 361 unreferenced NVN/NVN2/DLSS/ray-tracing stubs in `host/src/graphics/procs.rs` with a loud catch-all that logs/faults with the exact proc name if ever invoked in a later area of OOT.
  - Prune verified unused `DKB_` (Bananza) config/input aliases (`cfg/`, `input/`).
  - Verify against OOT's full shader archive before touching `ampere-spirv/src/emit/native/mesh/` + `mesh_info.rs` (~725 LOC), `ipc/offline_network.rs` (638 LOC), or `audio/src/vp9_decode.rs` (240 LOC) — only cut items proven 0-use across the full OOT image.
- **Expected delta**: `-1,500 to -3,000 LOC`.
- **Gate**: Full Forest + 360° pan capture + clean `git status`.

---

## 5. Reassessment Scorecard (Review After Cuts Complete)

When returning after Phase 2 to judge whether the cuts were good or bad, compare the final capture against Wave 21B across every row:

| Metric | Wave 21B (`6719eab1d`) | Target | Post-Cuts Result | Verdict |
|---|---:|---:|---:|---|
| Graphics + coherency LOC | ~162,000 | ~30,000–36,000 | *fill* | |
| Total tracked LOC | 337,524 | ~200,000–210,000 | *fill* | |
| Clean incremental build time (`--build`) | ~65 s | <25 s | *fill* | |
| Untraced Forest FPS (60s avg) | 27.71 FPS | ≥55–60 FPS | *fill* | |
| 360° Pan FPS | 23.16 FPS | ≥50–60 FPS | *fill* | |
| GPU busy / bubbles (`frame-causal.tsv`) | 18.06 / 21.79 ms | <14 / <3 ms | *fill* | |
| Submits / RPs / Barriers per frame | 14 / 126 / 664 | 2–4 / ~55–65 / <150 | *fill* | |
| Peak GPU memory (VRAM + GTT) | 14.56 GB | <5–6 GB | *fill* | |
| Peak cgroup RAM | 17.68 GB | <8–10 GB | *fill* | |
| Live compiles (`stage_compiles` / `live_pso`) | 0 / 0 | 0 / 0 | *fill* | |
| Visual fidelity vs. Switch 2 references | baseline | match or better | *fill* | |

---

## 6. Completed Cuts Ledger

Updated by each commit as it lands. To recover any removed code later, run `git show legacy-nvn-v1:<path>` or `git show <commit>^:<path>`.

| Step | Commit Title | SHA | Net LOC | Forest FPS | Pan FPS | GPU Busy | VRAM+GTT | Capture Dir |
|---|---|---|---:|---:|---:|---:|---:|---|
| Baseline | Wave 21B (`legacy-nvn-v1` tag target) | `6719eab1d` | — | 27.71 | 23.16 | 18.06 ms | 14.56 GB | `20261207T040330.928965Z-performance` |
| Commit 1 | `cut(nvn): remove dead program tapes, DGC generated commands, and null_slot` | `fcaf0343a` | −7,005 | 30.77 | 23.79 | 18.87 ms | 13.82 GB | `20261207T113230.021414Z-performance` |
| Commit 2 | `cut(graphics): drop duplicate GFX12 storage_surface VkImage split` — reverted by `b90b2228d` | `8534559ef` | 0 | 28.44 | 18.66 | 19.43 ms | 13.57 GB | `20261207T120045.450923Z-performance` |
| Commit 3 | `cut(tools): remove unreferenced capture, coverage, offset, and hot-text scripts` | `969c3c058` | −243 | 30.77 | 23.79 | 18.87 ms | 13.82 GB | `20261207T113230.021414Z-performance` (runtime untouched) |
| Commit 3b | `cut(tools): remove obsolete server-offload shader prep brokers and UI` | `fb2049466` | −2,398 | 30.77 | 23.79 | 18.87 ms | 13.82 GB | `20261207T113230.021414Z-performance` (runtime untouched) |
| Commit 4 | `direct(shaders): global direct VK_EXT_descriptor_heap ABI v5 with tic_meta and tsc_policy` | *this commit* | +1,631 | 28.79 (Quality) / 27.60 (Native pan) | 27.60 | 16.42 ms | 13.25 GB | `20261207T154313.239200Z-performance` (Native AA) + `20261207T160536.237480Z-performance` (Quality) |
| Commit 5 | `direct(memory): chunked zero-copy udmabuf pools and flat per-pool image alias registry` | *pending* | | | | | | |
| Commit 6 | `direct(commands): flat POD command capture and 1-stage direct VkCommandBuffer recording` | *pending* | | | | | | |
| Commit 7 | `cut(shaders): remove legacy CPU shader qualification, packet publication & descriptor catalogues` | *pending* | | | | | | |
| Commit 8 | `cut(memory): remove legacy alias theorem prover, shadowed coherency, raw_words & uffd guards` | *pending* | | | | | | |
| Commit 9 | `cut(commands): remove legacy 5-IR guest_commands, nvn/program, nvn/execute & worker pools` | *pending* | | | | | | |
| Commit 10 | `cut(nvn-abi): prune unreferenced NVN/DLSS/RT proc tables and inherited DKB/unused stubs` | *pending* | | | | | | |
