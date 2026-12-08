# Codebase Simplification and Cuts Plan

> **How to use this document in a fresh session**
> Read `AGENTS.md` and `tools/AGENTS.md` first, then follow the commits in order below. Each commit is self-contained, replaces its target subsystem **in-place** (no dual-backend toggle; `legacy-nvn-v1` / git history is the sole rollback), defines its acceptance gate, and must update the [Completed Cuts Ledger](#completed-cuts-ledger) with measured numbers before moving on. Never bundle multiple cuts into one commit.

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
- Any commit breaks visuals, introduces live shader compiles (`stage_compiles > 0` or `live_pso > 0`), or regresses untraced Forest FPS by `> 2%` (once a commit lands on `main`).
- Any pruned stub fires during title, movie, loading, or Forest gameplay.
- A change hits a GPU time regression exceeding `1.5 ms/f` — measure and report before proceeding.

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

### Direct-NVN Replacement & In-Place Cuts (Commits 4–8)

Every commit below replaces its subsystem **in-place** and deletes obsolete code immediately (`legacy-nvn-v1` tag / git history is the sole rollback; never carry a dual-backend compatibility flag). Keep `vk/`, `ampere-spirv/`, `nvn/{page_table,astc,pipeline,scene,descriptor/sampler}`, `native_window/`, `vi.rs`, and `fsr/`.

#### Commit 4: `direct(shaders): global direct VK_EXT_descriptor_heap ABI v5 with tic_meta and tsc_policy`
- **Completed (`d2409e07a`)**: Bumped to ABI v5 only, mapped fixed typed `OpTypeImage` runtime arrays directly onto the global `VK_EXT_descriptor_heap`, added `tic_meta` + `tsc_policy` + per-frame-slot `SceneDirectPool`, flipped FSR `Native` AA (`1920×1080`) as default, fixed `else-if` texture/image decode chains (`−2.45 ms/f` GPU busy).

#### Commit 5: `direct(memory): chunked sparse zero-copy udmabuf pools`
- **Implementation (in-place)**:
  - Simplify `memory` `host_import_lease` (drop `slab_size` / 64 MiB contiguous `ST_RW` expansion; return exact `Shared` `memfd` geometry).
  - Replace `SLAB_SIZE=64 MiB` / `MIN_HOST_IMPORT_BYTES=320 KiB` / `MAX_HOST_IMPORT_BOS=192` ReBAR spill (`nvn/src/allocation/host_import.rs`) with one unified **`8 MiB` `ChunkTable`** (`HostImportChunk` keyed by `(device_id, memfd, chunk_index)`):
    - Single-chunk pools (`first_chunk == last_chunk`, including the 45 KiB boot pool) bind sub-ranges onto their shared `8 MiB` DMA-BUF BO.
    - Multi-chunk / large sparse pools (`> 1` chunk) create a `VK_BUFFER_CREATE_SPARSE_BINDING_BIT | SPARSE_RESIDENCY | SPARSE_ALIASED` `VkBuffer` and use `lseek(SEEK_DATA)` + `vkQueueBindSparse` to back only resident non-hole chunks at init and on demand (GPU write ops, dirty `SEEK_DATA` flush before submit, `FlushMappedRange`/`InvalidateMappedRange`, `nvnEventInitialize`, `nvnTextureInitialize`).
  - Zero ReBAR fallback spill for large/mid CPU-accessible pools and zero `5.71 GB` eager pinning of untouched `2.55 GB` `memfd` holes.
- **Gate**: Zero `cap_hit` or ReBAR shadowed-allocation fallback, sharp drop in GPU `VRAM+GTT` and peak cgroup RAM, zero live compiles, Forest visuals + FPS clean.

#### Commit 6: `direct(shaders): eager direct-heap registration and remove legacy CPU shader qualification, packet publication & descriptor catalogues`
- **Implementation & Removal (in-place)**:
  - Eagerly realize registered textures at `nvnTexturePoolRegisterTexture` / `CopyBufferToTexture` / dirty `FlushMappedRange` (using `nvn/src/astc/` and `nvn/src/tiling/` GOB compute; set `VK_IMAGE_USAGE_STORAGE_BIT` only when used as storage) and write descriptors + `tic_meta` directly into the global heap (pre-filled with RADV `nullDescriptor`).
  - Remove legacy qualification/publication/catalogue layers:
    - `host/src/graphics/guest_shaders/resident/{qualification*,material*,cache,publication*}` (~8,800 LOC)
    - `host/src/graphics/guest_shaders/descriptors*` (3,463 LOC)
    - `host/src/graphics/guest_shaders/stages/{materials*,template*}` (~4,400 LOC)
    - `nvn/src/descriptor/{material*,heap*,layout*}` (~3,500 LOC; keep `sampler.rs`)
    - `ampere-spirv/src/interface/images/{canonical,generic,runtime}*` & `emit/native/images/{lookup,runtime,cache}*` (~1,500 LOC)
    - `vk/src/gpu/game/graphics/retained_heap/{indexed,array,binding_array,product,snapshot}*` (~1,000 LOC)
- **Expected delta**: `-21,000 to -23,000 LOC`.
- **Gate**: Build + Forest capture, zero live compiles, clean pixels & FPS win.

#### Commit 7: `direct(commands): flat POD command capture, direct VkCommandBuffer recording, flat per-pool alias registry, and remove legacy 5-IR/coherency/UFFD/worker stack`
- **Implementation (in-place)**:
  - Guest `nvnCommandBuffer*` appends compact POD tokens into a per-CB flat ring (zero `Arc`, zero `SmallVec`, zero global lock, zero destructor threads), preserving `AddCommandMemory`/`AddControlMemory`, refill callbacks (`defer_retry`), and `CallCommands`/`CopyCommands`.
  - At `nvnQueueSubmitCommands`: dereference `*Deferred` bindings, schedule the 6 NVN queues across bidirectional `SignalEvent`/`WaitEvent` edges without deadlock, walk the POD stream **once** into `VkCommandBuffer` (`dynamic_rendering`, `extended_dynamic_state3`, `vertex_input_dynamic_state`, GPL fast-linked pipelines, per-frame bump ReBAR rings + `vkCmdPushDataEXT`, `SamplePolicy::Binary` where predicate-only, 16 B occlusion stride + conditional copy/fill handling), batch naturally (~2–4 submits/f, ~55–65 RPs/f, <150 barriers/f).
  - Replace theorem-prover alias/coherency engine with a **flat per-pool list of live GPU-writable `VkImage`s** (~100–180 total) checked ONLY on RT bind, storage bind, image copy, or `nvnMemoryPoolFlushMappedRange` (`cpu_dirty` R8 glyph re-uploads; same-layout `vkCmdCopyImage`; incompatible-layout GOB compute), plus `HOST_READ` barriers on `nvnSyncWait`/`nvnQueueFinish`/`InvalidateMappedRange` (zero `userfaultfd` GPU guards).
  - Wire `native_window/` (`MAILBOX`), `vi.rs`, `native_scene/` (FSR 4.1.2), and AV1 movie output directly.
- **Remove in the same commit**:
  - `host/src/graphics/guest_memory/residency/{aliases*,intervals*}` (~12,571 LOC), `raw_words*` (1,774 LOC), `coherency*` (~7,200 LOC), `predicate.rs` (738 LOC) & `sampled_history` (~800 LOC)
  - `memory/src/host/{guard*,cpu_watch*,synchronous*,native_watch*}` (~6,800 LOC; keep canonical `memfd` mapping, `cpu_io`, `protect`)
  - `nvn/src/physical*` (2,179 LOC), unused `nvn/src/tiling/{islands,window,capture,seed}*` (~2,400 LOC; keep core GOB kernel)
  - `nvn/src/program*` (~14,300 LOC), `nvn/src/execute*` (3,955 LOC), legacy `host/src/graphics/guest_commands/{list*,render*,schedule*,queue*,buffer*,bindings*,worker*}` (~18,000 LOC)
  - Legacy `nvn-record-0..11`, `nvn-prepare-q*`, `nvn-retired-dro`, and `nvn-reclaim` thread pools.
- **Expected delta**: `-70,000 to -76,000 LOC`.
- **Gate**: Full title → movie → Forest → 360° pan pixel + video check, zero live compiles, ≥55–60 FPS target.

#### Commit 8: `cut(nvn-abi): prune unreferenced NVN/DLSS/RT proc tables and inherited DKB/FSR411 legacy aliases`
- **Change**:
  - Replace the 361 unreferenced NVN/NVN2/DLSS/ray-tracing stubs in `host/src/graphics/procs.rs` with a loud catch-all that logs/faults with the exact proc name if ever invoked in a later area of OOT.
  - Prune verified unused `DKB_` (Bananza) and legacy `FSR411` config/input aliases (`cfg/`, `input/`).
  - Verify against OOT's full shader archive before touching `ampere-spirv/src/emit/native/mesh/` + `mesh_info.rs` (~725 LOC), `ipc/offline_network.rs` (638 LOC), or `audio/src/vp9_decode.rs` (240 LOC) — only cut items proven 0-use across the full OOT image.
- **Expected delta**: `-1,500 to -3,000 LOC`.
- **Gate**: Full Forest + 360° pan capture + clean `git status`.

---

## 5. Reassessment Scorecard (Review After Cuts Complete)

When returning after Phase 2 to judge whether the cuts were good or bad, compare the final capture against Wave 21B across every row:

| Metric | Wave 21B (`6719eab1d`) | Target | Post-Cuts Result | Verdict |
|---|---:|---:|---:|---|
| Graphics + coherency LOC | ~162,000 | ~30,000–36,000 | 131,938 `.rs` (`135,524` w/ `memory/`) | Reduced (−30k); Phase 2 cuts incomplete |
| Total tracked LOC | 337,524 | ~200,000–210,000 | 211,023 `.rs` (~233.5k all text) | Hit `.rs` target |
| Clean incremental build time (`--build`) | ~65 s | <25 s | `not separately timed` (`cargo check --release` 6.98 s) | Unmeasured |
| Untraced Forest FPS (60s avg) | 27.71 FPS | ≥55–60 FPS | 36.01 FPS (37.06 last-10s; 34.77 traced) | +30% vs baseline; below 60 FPS target |
| 360° Pan FPS | 23.16 FPS | ≥50–60 FPS | 36.01 FPS (`--pan-360`) | +55% vs baseline; below 50–60 FPS target |
| GPU busy / bubbles (`frame-causal.tsv`) | 18.06 / 21.79 ms | <14 / <3 ms | 16.97 ms/f busy (`61.1%` fdinfo util; bubbles not computed) | −1.09 ms/f busy |
| Submits / RPs / Barriers per frame | 14 / 126 / 664 | 2–4 / ~55–65 / <150 | `not re-measured` | Unmeasured in current analyzer output |
| Peak GPU memory (VRAM + GTT) | 14.56 GB | <5–6 GB | 13.76 GiB (`8128028` VRAM + `6295656` GTT KiB) | −0.8 GB; well above 5–6 GB target |
| Peak cgroup RAM | 17.68 GB | <8–10 GB | 9.81 GiB (`VmHWM 10289100 kB`) | Hit <10 GB target |
| Live compiles (`stage_compiles` / `live_pso`) | 0 / 0 | 0 / 0 | 0 / 0 (`cache_links=546`, `disk_hits=726`) | Pass |
| Visual fidelity vs. Switch 2 references | baseline | match or better | match (`window-63.webp`, `window-170.webp` verified) | Pass |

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
| Commit 4 | `direct(shaders): global direct VK_EXT_descriptor_heap ABI v5 with tic_meta and tsc_policy` | `d2409e07a` | +1,631 | 28.79 (Quality) / 27.60 (Native pan) | 27.60 | 16.42 ms | 13.25 GB | `20261207T154313.239200Z-performance` (Native AA) + `20261207T160536.237480Z-performance` (Quality) |
| Commit 5 | `direct(memory): chunked sparse zero-copy udmabuf pools` | `330f07ccd` | +726 | 28.72 (Native pan) | 28.72 | 16.50 ms | 11.67 GB | `20261207T164312.685360Z-performance` (cap_hit=False, 548 BOs) |
| Commit 5b | `cut(memory): remove obsolete read-only DMA-BUF pilot, adaptive source-watch, and shadow-pool fallback` | `d22265f37` | −2,264 | 29.41 (Native pan) | 29.41 | 16.74 ms | 12.14 GB | `20261207T170105.848138Z-performance` (cap_hit=False, 544 BOs) |
| Commit 6 | `direct(shaders): eager direct-heap registration and remove legacy CPU shader qualification, packet publication & descriptor catalogues` | `3b9b676ce` | −25,475 | 32.35 (Native pan) | 32.35 | 17.91 ms | 13.88 GB | `20261207T190348.493838Z-performance` (`stage_compiles=0`, 541 BOs; `ampere-spirv/` kept untouched to preserve ABI v5 cache) |
| Commit 6.5 | `cut(ampere-spirv): remove obsolete qualification analysis, scalar offset evaluator, and legacy image-lookup compiler paths` | `8ae25da02` | −7,153 | 36.51 (Native pan) | 36.51 | 16.87 ms | 13.59 GB | `20261207T194214.180004Z-performance` (`stage_compiles=0`, `live_pso=0`, fresh `3cfad507049c8b11` cache, 536 BOs) |
| Commit 7 | `direct(commands): flat POD command capture, direct VkCommandBuffer recording, flat per-pool alias registry, and remove legacy 5-IR/coherency/UFFD/worker stack` | `b0bc36741` | −64,341 | 31.96 (31.33 traced) | 31.96 | 17.71 ms | 13.71 GB | `20261208T015507.342029Z-performance` (`stage_compiles=0`, `live_pso=0`, `cap_hit=False`, 576 BOs) |
| Commit 8 | `cut(nvn-abi): prune unreferenced NVN/DLSS/RT proc tables and inherited DKB/FSR411 legacy aliases` | `2c209a967` | −222 | 36.01 (34.77 traced) | 36.01 | 16.97 ms | 13.76 GiB | `20261208T022604.419998Z-performance` (combined gate w/ Commit 8b; `stage_compiles=0`, `live_pso=0`, `cap_hit=False`, zero `nvn.unimplemented` traps) |
| Commit 8b | `cut(dead-code): remove dead code and eliminate all workspace compiler warnings` | `HEAD` | −3,717 | 36.01 (34.77 traced) | 36.01 | 16.97 ms | 13.76 GiB | `20261208T022604.419998Z-performance` (`0` workspace warnings, fresh `7c18808d7ed2a573` cache, `stage_compiles=0`, `live_pso=0`, `cap_hit=False`, 580 BOs) |
