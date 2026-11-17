# Run16 user-uniform bound compatibility

## Actual failure and immutable source

Run `20261117T031611.630115Z-performance`, source
`06ea9c900ec30d0ee282d36df8e6a0c7b2c57b0e`, used compiler
`7eb1a50c17dfcf2fd3fb98fa516dce5ef413e7e449db5ada79f709d13c4b5089`.
Its host SHA-256 was
`3bb0b6a206b2ed115b22403809a01faeb67358d9fd4ea90238f78cc46affdee5`;
the native guest library SHA-256 was
`786e190dffb78700396574486005f72ccbbe476484f4a9c10a04b6f918b249f2`.
The recorded executable/compiler join is in `verification.json`, SHA-256
`5fd769c44a7c18a05edda0796d7fbf19ec8e9a0a9ee956cec2531a537a587407`.
Its executed Vertex fault had 4,968 misses, access `0x5`, width 4, and first
coordinate `0x6000002a8` at native site `+0x30`.
Access `0x5` means READ | CONSTANT. This coordinate encodes bank 6 and byte
`0x2a8`; it is not a guest virtual address.

The incident is `build/profile-rust/incidents/incident-1794885738500747939-3592130.txt`
under the runtime-image integration worktree. Its SHA-256 is
`1ece5dae0354ec1a4e26935b80c76490fe62dc754f1d3a4607f8c3637a630cd6`.

`source-inspection.json` authenticates both retained file checksums and both
source identities before decoding five actual MOV instructions. It publishes
metadata only. The critical source is
`0768a44f04180f18907961b7b459822029b16613487cd092b91e7c141d115727`.

| Native site | Original operation | Predicate | Address construction |
| --- | --- | --- | --- |
| `+0x30` | `MOV R14, c[6][0x2a8]` | Always | Fixed bank and byte |
| `+0x60` | `MOV R18, c[6][0x248]` | Always | Fixed bank and byte |

Neither instruction obtains its address from preceding register values. The
source starts after its 128-byte graphics header, so the first instruction above
is at code byte `0xb0`.

The independent NVN ownership receipt on PR170, commit
`9510dec9f78a2552712e61e6ba629703454fe0a9`, joins bank 6 to Vertex UBO slot 3.
The complete queued capture, physical use and root descriptor all have 192 bytes.
No resource-side truncation was demonstrated. Empty global-span diagnostics do
not mean the direct constant bank was omitted.

## Compatibility basis and its limit

[nxnative issue 2218](https://github.com/seedds/nxnative/issues/2218) reports
disassembly of this game's NVN2 SDK: BindUniformBuffer at `0x67bc80` emits method
`0xe02` with size bits `((n + 0xff) >> 8) << 20`.
[Its correction](https://github.com/seedds/nxnative/commit/1d090a6) uses a
256-byte rounded extent, retains the memory in the rounded tail, and returns zero
past that extent. The author explicitly leaves direct Ampere console measurement
of the out-of-range result open. The issue's eventual visual regression was
attributed to a fork's stale size table, not evidence for unrestricted reads.

Hookshot `6fb89a33fe6f1f576eb9f8072eb031366cbcc4b5` uses bound-size uniform
descriptors (`gpu/vk/vk_draw.cpp::uniform_range`) and enables robustness2 for
Auto/On when supported (`gpu/vk/vk_main.cpp`). Its CBUF lowering performs an
ordinary descriptor load. This is a host implementation precedent. Vulkan's
[robustBufferAccess2 contract](https://docs.vulkan.org/spec/latest/chapters/shaders.html#shaders-robust-buffer-access)
returns zero beyond the checked descriptor range; it does not establish NVN
semantics or automatically apply to this compiler's physical-address loads.

The paired NVN change `3c93e4a50712d5e22dd2c9fba68ed80a5231fede` derives the
effective extent at the shared binding boundary, with actual queued tail bytes.
For this 192-byte binding the effective extent is 256; both recorded reads remain
outside it. The compiler must neither widen to the containing pool nor zero the
valid rounded tail.

## Compiler behavior

Source checkpoint: `b35babe10ca876d3c15ef498e973a385b0b2ee4a`.

Only graphics-layout user banks are eligible: C3..C16, plus C17 in Geometry.
C0/C2 are driver metadata, C1 is immutable source, and C17 otherwise carries
driver data. Compute-layout/global pointer accesses retain their existing guards.

| Executed access | Result |
| --- | --- |
| Fully in-range and valid | Original native load |
| Aligned extent failure in a present, nonempty user bank | Zero |
| Missing physical owner, empty descriptor or bad alignment | Original fault |
| Metadata/source bank extent failure or invalid bank | Original fault path |
| Vector crosses a user bound | Valid words load; out-of-range words resolve individually |

The pre-existing bank-24 unbound sentinel is unchanged. No root ABI, source
analysis, allocation, coherency or fault-report payload is replaced. The new
policy check occurs only in the failed-load arm; successful reads keep the same
qualification. The inline/capture and outlined paths share one bounds helper.
Every modified Ampere source and the new helper are normal compiler-identity
inputs; there is no cache identity exemption.

## Validation status

Formatting, source inspection and `git diff --check` passed. All six touched
handwritten source/guidance files are below 500 lines (largest: 400).
At the source checkpoint this agent had invoked no compiler, validator, build or game.
The integrating owner subsequently passed Build17 and the authentic typed check below.
Real-game acceptance is separate.

Reproduce the bounded, actual-input source inspection from this worktree:

```sh
python3 build/diagnostics/run16-uniform-bound-20261117/inspect_source.py \
  /home/igorw/Documents/zelda-rust/build/profile-rust/shader-cache/native-source \
  0768a44f04180f18907961b7b459822029b16613487cd092b91e7c141d115727 \
  0x10 0x20 0x30 0x50 0x60 \
  --output build/diagnostics/run16-uniform-bound-20261117/source-inspection.json
```

The inspector caps address space at 256 MiB, execution at ten seconds and retained
source ingestion at 64 MiB. It reads the authenticated original; it neither emits
guest bytes nor modifies the source/cache.

## Build17 captured-input validation

The integrating owner built frozen source `8afde239355d24d53bc152f6d5229c5cf83e7bb9`
in 163.999 seconds. `build17-provenance.json` records the exact host, producer,
new compiler, source tree, build command and original file hashes.

`typed-validation.json` is the exact metadata result from the independent fresh
cache. The unchanged actual request
`37e68271679d73935a053fef35b0c6cc1d05ea325b95c2db988f35e44dec636a`
compiled and passed SPIR-V validation in 167.985 ms. Its 11,716-word Vertex artifact
has canonical key
`bbbb6432d50ee9b5278fdb763542775f7ff2f6a63ddf0ed5390e0929186ca59e`
and fingerprint
`5869708cb7f8029efea5b7703f19cab8aae4c5073c6e016190a64bf61ef60309`.
The genuine new compiler identity is
`83efc967a97a79c94878897a27ab3b5841a551d2d6b669d1d854ea87e503630c`.

This validates typed emission and the inline/outlined control-flow structure.
It does not execute zero results, verify a displayed forest scene or establish
60 FPS. Private source copies, compiler logs and SPIR-V remain in the integrating
owner's validation directory and are not published here.
