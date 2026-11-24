# Zelda recompilation source map

Local handoff for the Rust-port orchestrator. Paths and working-tree status checked on 8 November 2026. This is a map of the existing implementation, not a prescribed Rust architecture or permission to modify the original project.

## Machines and project roots

| Location | Purpose |
| --- | --- |
| **Server:** `/home/igorw/Work/zelda-pc` | Canonical C, C++, Python and shader sources. Do development, CPU analysis and builds here. |
| **Server:** `/home/igorw/Work/zelda-rust` | Separate destination Igor created for the Rust project. This document lives here. |
| **Desktop:** `/home/igorw/Documents/zelda_pc` | Runtime staging, GPU execution, timed input routes, logs and frame captures. Not the canonical source checkout. Note the underscore in this path. |
| **Desktop:** `/home/igorw/Work/zelda-pc` | SSHFS view of the server source, through `/home/igorw/Server/Work/zelda-pc`. Editing it edits the server project. |
| **Desktop:** `/home/igorw/Work/zelda-rust` | SSHFS view of the Rust destination, through `/home/igorw/Server/Work/zelda-rust`. |
| **Server:** `/home/igorw/Frameworks/mesa` | Read-only Mesa driver source. Desktop view: `/home/igorw/Server/Frameworks/mesa`. Use the revision matching the installed driver when tracing RADV. |

The server SSH alias is `server`, hostname `igor-server`. The gaming machine's alias and hostname are `desktop`. A cloud agent cannot access these paths merely by reading this document. Its local worker or configured remote connection must provide that access.

The Mesa checkout follows upstream `main`. The `mesa-26.2.5` tag is also available locally for the installed driver source. Read a versioned file with `git -C ~/Frameworks/mesa show mesa-26.2.5:src/amd/vulkan/radv_queue.c` on the server, or use the desktop SSHFS path. Do not build or modify the reference checkout.

Keep the original project read-only during the separate port. Do not reset, clean, stash, commit or change its branch. Do not create Git worktrees. Keep Rust implementation work in `zelda-rust`.

## Read these first

All relative paths in the next sections are beneath the **server source root**, `/home/igorw/Work/zelda-pc`.

1. `AGENTS.md` and `runtime/AGENTS.md`: local constraints and implementation hazards.
2. `docs/oot-bringup.md`: Zelda-specific input preparation and supported Linux build commands.
3. `runtime/cpu.h`, `runtime/host.h`, `runtime/dispatch.h` and `recomp/layout.py`: the generated-code ABI and address-layout contract.
4. `runtime/gfx.h`, `runtime/nvn_api.h`, `runtime/nvn_obj.h` and `runtime/vk_exec.h`: graphics interfaces and state ownership.
5. `THIRD_PARTY_NOTICES.md`, `LICENSE` and `LICENSE-MIT`: provenance and licensing.

`README.md`, `docs/building.md` and `docs/architecture.md` contain useful inherited context, but some claims describe TotK or Bananza rather than this Zelda branch. Some architecture descriptions also predate recent changes. Verify behaviour against source and actual Zelda runs. The inherited executable name `dkb` and many `TOTK_*` configuration names remain in use.

## Choose the source baseline deliberately

The current branch is `oot-bringup`, with HEAD at **`597b0f9`**, `Separate native input capture from asynchronous replay`.

- **Last verified working baseline:** HEAD `597b0f9`, desktop run V159. Its steady-route result was **19.527 FPS**. Forest gameplay renders, but existing ghosting and other visual faults remain. This is not a finished or fully correct renderer.
- **Working tree at handoff:** 20 staged files contain an uncommitted upstream-derived spike. It adds real event scheduling, per-queue fences, event-resume captures, sampler variants, shader-register preservation and resolution-cache reuse.
- **Latest experimental run:** V160 built and exited successfully after 125 world seconds, with no reported shader failures, skipped draws or unimplemented calls. Steady performance regressed to **12.441 FPS**. Validation layers were disabled. Visual acceptance is still pending. Do not treat the spike as an approved replacement for V159.
- The desktop `build/oot-update/dkb` currently contains the V160 experimental executable. A binary on disk is not proof that it matches HEAD.
- The source checkout also has unrelated untracked `.pi/` content. Leave it alone.

Inspect before choosing what to port:

```sh
git -C /home/igorw/Work/zelda-pc status --short
git -C /home/igorw/Work/zelda-pc diff --cached --stat
git -C /home/igorw/Work/zelda-pc show 597b0f9:runtime/vk_backend.c
```

`git show <commit>:<path>` reads the committed baseline without disturbing the experimental working tree. Source status will evolve after this handoff, so recheck it rather than assuming this snapshot remains current.

## Host runtime: `runtime/`

These are navigation groups, not proposed Rust crate boundaries. The existing runtime has shared state and callbacks across these files.

| Responsibility | Starting files |
| --- | --- |
| Startup, execution and host-call dispatch | `main.c`, `boot.c`, `loader.c`, `dispatch.c`, `dispatch.h`, `hostfn.c`, `host.h` |
| Generated-code ABI and instruction helpers | `cpu.h`, `simd.h`, `simd_fp.h`, `pauth.c`, `guest_jump.c`, `guest_jump.h` |
| Guest address space and memory operations | `memory.c`, memory declarations in `host.h`, `platform/linux.c` |
| Guest threads, virtual-core scheduling and SVCs | `kernel.c`, `kernel.h`, `svc.c` |
| IPC and host service overrides | `ipc.c`, `ipc.h`, `ov_*.c`. The overrides include graphics, media, input, system and offline network behaviour. |
| Filesystem, RomFS and save transactions | `fs_host.c`, `fs.h`, `romfs.c`, `romfs_path.h` |
| Configuration and game adjustments | `cfg.c`, `cfg.h`, `patches.c`, `frame_rate.c`, `resolution.c` |
| Host platform abstraction | `platform/platform.h`, `platform/common.c`, `platform/linux.c`. `platform/win32.c` is the other host implementation. |
| Input and window integration | `input.c`, `input_map.c`, `input_sdl.c`, `motion_fusion.c`, `gfx_window_sdl.c`, `swkbd_sdl.c` and their headers |
| Audio and movies | `audren.c`, `audio_host.c`, `audio_mixer.c`, `audio_effects.c`, `audio_reverb.c`, `audio_input.c`, `ov_movie.c`, `ov_codec.c`, `ov_media.c` |
| Menu and UI | `ui/`, `ui_text.c`, SDL integration files. `third_party/imgui/` supplies the inherited UI dependency. |
| Diagnostics and capture | `perf.c`, `flight.c`, `vk_dump.c`, `vk_crumbs.c`, `rdoc.c`, `nvn_mode_trace.c` |

Files named `*_probe.c` are diagnostic programs, not separate production subsystems or evidence that Zelda gameplay works. Windows files and inherited features are not automatically required for a Linux-only port.

### Graphics path and ownership

| Layer | Starting files and role |
| --- | --- |
| Guest NVN entry points | `nvn_procs.c`, `nvn_procs.inc`, `nvn_procs_nvn2.inc`, `nvn_api_core.c`, `nvn_api_obj.c`, `nvn_api_nvn2.c`, `nvn_ext.c` |
| Recorded command representation | `nvn_api_cmd.c`, `nvn_api.h`, `nvn_obj.h`. Includes recording lifetimes, deferred operands and submit preparation. |
| Texture descriptors and layouts | `nvn_tex.c`, `nvn_tex.h`, `nvn_copy_layout.h`, `tex_deswizzle.c` |
| Replay queue and backend lifetime | `vk_backend.c`, backend interface in `gfx.h`, shared declarations in `vk.h` |
| Command replay and per-execution state | `vk_exec.c`, `vk_exec.h`, `vk_exec_draw.c`, `vk_exec_xfer.c` |
| Immutable uniform captures and native inputs | `vk_usnap.c`, `vk_native_input.c`, `vk_native_input.h` |
| Guest pool storage, mappings and mirrors | `vk_memory.c`. Read alongside CPU memory tracking and completion callbacks. |
| Texture images, samplers and write-back | `vk_texture.c`, `vk_formats.c`, `vk_astc.c`, `tex_astc.c`, `tex_astc_mt.c` |
| Vulkan recording and physical synchronisation | `vk_rec.c`, `vk_rec.h`, `vk_sync.c` |
| Device, capabilities and allocations | `vk_device.c`, `vk_caps.c`, `vk_vma.cpp` |
| Shader service and pipelines | `gfx_shader.c`, `vk_pipeline.c` |
| Presentation and optional host post-processing | `gfx_present.c`, `vk_color.c`, `vk_fsr.c`, `vk_fsr411*`, `vk_scene_motion*`, `shaders/` |

The main flow is generated guest code calling host NVN entry points, recording commands, preparing submission-owned data, replaying through `vk_exec*`, and issuing Vulkan work through `vk_rec` with real completion fences. Memory uploads, GPU write-back and CPU visibility cross this flow. Do not split those responsibilities without defining who owns each allocation, capture and completion callback.

`vk_usnap.c` captures uniforms, not the whole guest address space. `vk_native_input.c` resolves native shader inputs using the appropriate capture and ordered GPU reads. On the current RADV setup, guest pools use shadow storage and device-local mirrors. Emulator host-pointer import optimisations are not automatically equivalent to this path.

### Shader translation is a separate reusable stack

1. `runtime/nvn2_lower.cpp` adapts captured Switch 2 Ampere programs to the existing shader-service interface.
2. `runtime/third_party/eglantine/shader_recompiler/` contains the maintained C++ Ampere lowering code, including local fixes.
3. `runtime/gfx_shader.c` manages translation requests, reflection, stored inputs and shader-cache identities.
4. `tools/xlate/Program.cs` and `tools/xlate/patches/` adapt the Ryujinx translator, built by `tools/build_xlate.py`.
5. `tools/vendor/ryujinx/` and `tools/vendor/macnativegames/` are upstream vendor inputs. Keep them unchanged. Supported adaptations belong in the owning adapter or patch mechanism.
6. `build/xlate/totk_xlate` and `build/xlate/totk_xlate.id` are the built translator and its cache identity. Keep the pair together.

This machinery can initially remain behind a narrow interface rather than becoming a second shader-compiler rewrite. Native matrix, task and mesh behaviour must survive the port. Stored shader `.in` files already contain lowered code, so replaying them alone does not validate a changed Ampere lowerer.

## Recompiler and build tooling

| Path | Contents |
| --- | --- |
| `recomp/gen.py` | Recompilation driver. |
| `recomp/lifter.py`, `regs.py`, `flags.py`, `simd_c.py` | ARM64 lifting and generated C emission. |
| `recomp/nso.py`, `module.py`, `jumptables.py` | Executable parsing and module analysis. |
| `recomp/layout.py` | Single source of truth for module bases. Emits `layout.h` and `layout.json`. |
| `recomp/patches.py`, `recomp/patches-*.txt` | Generator patches and inherited game-specific patch descriptions. Do not assume another game's patch applies to Zelda. |
| `tools/build_game.py` | Supported host and generated-code build. Produces Ninja rules and checks objects. |
| `tools/prepare_oot_nso.py`, `tools/third_party/zstd_zbic/` | Zelda executable preparation and the ZBIC decoder. |
| `tools/nup_romfs.py` | Verified RomFS index and overlay over the private NUP container. |
| `tools/build_xlate.py`, `tools/xlate/` | Supported shader-translator build and patches. Read `tools/xlate/AGENTS.md` before changing that subtree. |
| `tools/check_content.py` | Staged-content check preventing accidental publication of game-derived files. |
| `build/oot-update/build.ninja` | Current Linux compilation inventory. Useful for distinguishing linked runtime files from unused source. Generated, not an editing target. |

The existing generator emits GNU C with specific calling conventions, vector types and runtime entry points. Retaining generated C initially requires preserving the ABI, not merely reproducing function names in Rust. Start with `Cpu`, `GuestFn`, `RtModule`, guest jump handling, module layout and host callbacks. Guest addresses currently equal host addresses, and the scheduler governs when guest threads may execute.

## Private inputs and generated outputs

These are local development inputs, **not publishable source**. Do not upload them to a cloud workspace, commit them or include them in a handoff archive. Leave the original dump and live saves unchanged. Do not print or copy key values.

| Server path beneath `zelda-pc` | Purpose |
| --- | --- |
| `game/` | Original game material and intake files. `game/oot-update/exefs/` contains the original executable inputs for the update. |
| `build/oot-update/exefs/` | Prepared executable modules and NPDM used by the current build. |
| `build/oot-update/expected.json` | Hash expectations for the prepared executable inputs. |
| `build/oot-update/romfs/` | Asset index and container link. The target of `romfs.bin` must be valid on the machine running the game. |
| `generated/oot-update/` | Private generated C for `main`, `subsdk0` and `sdk`, plus generated layout and patch headers. Change the generator, not these files. |
| `build/oot-update/` | Host executable, objects, build rules and development evidence. Much of it is private or game-derived. |
| `build/profile-oot-update/save/` | Canonical live save data. The desktop currently reaches it through the server mount. Never use it for destructive port experiments. |

The source tree has `.venv` for the Python 3.12 build and lifter. The inherited documentation also describes `.venv-py314` for tools needing Python 3.14, but that environment is currently absent from this server checkout. Virtual environments are machine tooling, not Rust-port source.

For reference, the current supported host build runs **on the server, from `zelda-pc`**:

```sh
.venv/bin/python tools/build_game.py --version oot-update \
  --exefs build/oot-update/exefs --romfs build/oot-update/romfs \
  --expected build/oot-update/expected.json --jobs 8
```

This writes into the original project's build directory. It documents the existing build, not an instruction to rebuild or overwrite the reference during the separate port. Establish separate port outputs before building Rust integration.

## Research, measurements and desktop evidence

On the **server**, beneath `/home/igorw/Work/zelda-pc`:

- `build/notes/upstream-watch/20261108-refresh.md`: recent upstream mechanisms, exact revisions, links and applicability caveats. Written before the uncommitted spike, so its source-gap statements describe that earlier snapshot.
- `build/notes/upstream-watch/20261108-source-count.json`: measured source counts. Physical lines are not a proven minimum or an authorship count.
- `build/notes/vendor-rust-assessment.md`: earlier reuse and Rust assessment.
- `build/notes/upstream-watch/v160-build.log`: supported build evidence for the current experimental runtime.
- `build/notes/`: accumulated investigations and captures. Temporary evidence, not another canonical implementation. Files named `before`, saved patches and old proposals may describe rejected approaches.

On the **desktop**, beneath `/home/igorw/Documents/zelda_pc`:

- `build/oot-update/v159-last-good/`: baseline `result.json`, `boot.log`, final PNG and recorded input.
- `build/oot-update/v160-upstream-spike/`: latest experimental boot log, final PNG, recorded input and pre-run save hashes.
- `build/oot-update/v152-perf-baseline/`: older baseline and profiling material.
- `build/oot-update/stall-capture/run-v159-last-good.sh` and `run-v160-upstream-spike.sh`: exact launch presets used for those comparisons. A script name does not select a historical binary.
- `build/oot-update/overnight-v150-input.txt`: shared timed continuation and camera route.

Most full frame captures remain on the desktop. Do not assume every desktop evidence directory is mirrored to the server. Images show one moment, not a measured flicker rate. Keep neural rendering, AA and actual queries intact when claiming equivalent output. Do not use skipped shaders, guessed results or an emulator as a substitute deliverable.

GPU runs belong on desktop workspace 4 without switching Igor's active workspace. Existing bring-up policy bounds runs with 12 GiB RAM, no swap and a wall-clock timeout. Use game-owned frame captures, not screenshots of Igor's desktop. New tests or synthetic harnesses require Igor's permission under the source project's current policy.

## Upstream references and licences

The maintained local reference code is in `runtime/third_party/` and `tools/vendor/`. `tools/fetch_refs.sh` describes pinned external references, but the `refs/` directory is currently absent. Do not assume it exists or run the fetch script merely to get oriented. It creates and replaces checkouts.

The upstream-watch report links the relevant Hookshot, ocarina-recomp, Fritchii, Lichii and Eglantine work. Those projects are behavioural and implementation references, not replacements for the native recompilation deliverable.

The combined project is GPL-3.0-or-later, with inherited MIT components and other attributed dependencies. `THIRD_PARTY_NOTICES.md` records local adaptations. A Rust translation does not remove upstream licence or attribution obligations. Keep external framework checkouts read-only, and do not install dependencies or build inside them.

## Suggested first handoff back to Howaclawa

Bring back the chosen baseline revision, proposed ownership boundaries, retained C and C++ interfaces, and one real bootable vertical slice before completing the whole port. For later milestones, record source revisions, build commands, actual desktop results and unresolved faults. A successful compile alone does not establish a working game.
