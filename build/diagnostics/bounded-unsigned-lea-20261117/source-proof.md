# Bounded opaque LEA address indices

Source change: `702505967cd4419db6a8a7159c4767be683b04c2`.
Base: `21ee27fa5f15e1bb3d49dd35662859621662a616`.
The change is confined to Ampere analysis and its guidance. It adds no guest reads, runtime resource owner, executable cache or emitted operation.

## Actual source boundary

The complete immutable Run20d evidence is separately published at `856daa933cf54e8aca809a156861285bc4c5dcb3`, branch `investigation/run20d-dd497-fault-20261117`, under `build/diagnostics/run20d-dd497-fault-20261117/`.

The declared writer has Vertex source `2dbbc16096d203f7471653ba0a6d02da3f09145105c7f0f75ae5109f9d490cb7` and Fragment source `ab343f95687f12cf370aef27bf20a28490ae733b54d2297d7ac05eea393cc412`. Their authenticated complete instruction streams contain no vertex global store/atomic and one fragment global atomic. Graphics source files include an 0x80-byte header, excluded from compiler instruction sites.

| Native site | Source offset | Relevant operation |
| --- | --- | --- |
| +0x280 | 0x300 | LEA.low forms R6 from R8 shifted left2, plus C0[0x510], publishing carryP0 |
| +0x290 | 0x310 | IMAD.X forms R7 from C0[0x514] plus carryP0; both multiplicands are zero |
| +0x2b0 | 0x330 | Four-byte global atomic through R6:R7, displacement0 |

C0[0x510]/[0x514] is the fixed fragment SSBO0 pointer. R8 depends on interpolated fragment values and float-to-int calculations. No exact invocation value is assumed.

## Complete unsigned bound

For any 32-bit result x and encoded shift s in0..31, LEA.low first computes

`d = (x << s) mod 2^32 = 2^s * (x mod 2^(32-s))`.

Therefore `0 <= d <= 2^32 - 2^s`. Both extrema are reachable, and the interval also contains harmless unreachable gaps when s is nonzero. For the actual s=2, the complete offset bound is **0..0xfffffffc**. Unknown float conversion results cannot escape it because the register still holds exactly32 bits.

The low addition publishes its unsigned carry. The matched zero-multiplicand high addition produces `(base + d) mod 2^64`. This source fact alone does not authorize a nonwrapping guest interval: the existing runtime uses checked64-bit pointer addition, includes the actual access width, validates original allocation/mapping and queued pointer authority, and retains unresolved fallback if those checks fail.

## Representation and conservative boundaries

The implementation reuses `ScalarExpr::bounded`. The range has an independent value identity, stays nonempty in `GlobalDisplacement::terms`, and is not invocation-invariant. This preserves existing rejection of exact nested pointer chasing, constant-leaf capture and loaded image-handle recovery. It does not invent a scalar value or queued bytes.

Known scalar expressions follow the original path. Expression-budget failure is not converted into a guessed precise expression. The fallback only covers a missing scalar value for the recognized nonnegative, nonextended LEA.low form. High, extended and negated forms retain unknown provenance. A high-word pointer still needs the existing matching CB64 root and carry proof. Ambiguous origins and unresolved alternatives remain unresolved. CFG joins keep their existing rule that differing displacement witnesses widen to unknown; independent ranges are not treated as correlated point values.

The existing NVN planner can use a complete bounded root to filter fallback permissions against reachable intervals. Other unresolved consumers still keep their permissions. No NVN source change is needed.

## Validation prepared before Run22

No compiler, analyzer or GPU was invoked for this checkpoint. Source authentication, raw instruction-field decoding, implementation audit, rustfmt and diff checks completed.

The real-input paths and SHA-256 values are in `real-inputs.json`. These files were extracted from the authenticated original, not generated fixtures. The private control and code files are deliberately untracked.

Build the existing inspector with:

```sh
cargo build --release -p ampere-spirv --bin ampere-spirv
```

Then inspect the saved original:

```sh
target/release/ampere-spirv inspect \
  /home/igorw/Documents/zelda-worktrees/forest-bounded-lea-20261117/build/private/bounded-unsigned-lea-20261117/fragment.control \
  /home/igorw/Documents/zelda-worktrees/forest-bounded-lea-20261117/build/private/bounded-unsigned-lea-20261117/fragment.code
```

Expected analysis change, to verify rather than assume: the indexed global root at+0x2b0 retains bank0/byte0x510/access3/width4 and gains a nonempty independent displacement range0..4294967292. Its global unresolved READ|WRITE should clear from3 to0 because this is the only global store/atomic. Program shape, instructions, constant reads, image uses and the admitted-root hint key remain unchanged. Runtime authority is not evaluated by this inspection.

`validate.py` reuses the already reviewed exact-record helper. It preserves all290 bytes of authentic request `3a4510dc14a0215acfccaf6943ad5659f8e739440a86d51a43d0a46eb41cc453` except the compiler-identity field, selects the genuine new compiler, compiles in a fresh cache, validates its fingerprint and complete artifact, and runs spirv-val. The helper has a60-second combined deadline and1GiB per worker address-space limit; the root owner can retain its existing2GiB aggregate/zero-swap wrapper. No old artifact is copied or relabeled.

## Limits

The old writer's C0 value was not retained, so the saved run does not prove that its actual SSBO0 window excludes the pointer table. The declared write is not proof of an executed atomic to that table. Cross-queue event waits also mean a larger recorded packet can legitimately produce an earlier packet's native inputs. The NVN generation and release/acquire investigation is separate.

Run20d had frame dump configured, changing sharing and batching. Its manual marker was never created; no frame was captured. This metadata neither explains the normal white-world presentation nor claims forest acceptance. At the source checkpoint, actual source analysis, typed compilation and normal runtime activation remained to be checked; the completed validation follows below.

## Executed Build22 and Run22 validation

The root owner built revision40073e575784360a329c9c013561f5122682418c and inspected the authentic fragment with compiler6ae4a7bda83433853420a3c6e24d6f147590cc158b2f95f069a6aa2ae845f6b7. The inspector returned0 and reported the exact expected bank0/byte1296/root instruction688, width4, independent offset range0..4294967292, and unresolved_global_access0. The earlier unresolved3 is a source-derived expectation, not a newly run before-inspector comparison.

The normal Run22 startup then compiled both authentic exact requests. Their isolated children exited0 in80ms and83ms. The typed6296-word and generic4914-word artifacts have independently verified cache checksums and full SPIR-V/ABI/stage fingerprints. Each full fingerprint equals the corresponding artifact under the old83ef compiler. The compiler identity and artifact keys changed normally; no old artifact was relabeled or copied into the new cache.

The typed whole-draw recipe7fcd19cd1ddcce4c7fdedb798c57a969ef5372007da16c0238f0424c21bb6ecf queued exact native job1145 with9306 total words and returned successfully in100ms. Generic predecessor recipe3bcf8c64103d7a666ccfb7cad6e88a60c0b14a6659184a8690f4718abaa898fe queued595 with7924 words and returned successfully in101ms. The retained phase completed with898 owners installed and0 unavailable products. Its reviewed owner drains each queued ID through native_pipelines insertion before that completion. This combines explicit per-ID driver returns with the owner completion invariant; it does not invent a per-ID installation log.

The forest load reached a live bound rejection for the actual source at command(queue5168640032,submit70802,cursor22208). C0[0x510] was0x25e90d000 with a23360-byte original allocation. The newly retained offset bound was0..0xfffffffc with4-byte access width. Its checked absolute window [0x25e90d000,0x35e90d000) excludes the earlier low pointer-table address0x1af9b6580. This proves current activation; Run20d's original writer base was not captured, so retrospective exclusion remains unproved. The logged rejection does not claim an executed atomic at any candidate address.

All exact hashes, commands, artifact and recipe identities, selected log rows, owner-source identity and a fixed64886-line log-prefix hash are in run22-validation.json. capture_run22.py reconstructs this metadata without a compiler or GPU. The separate prepared validate.py was not executed because ordinary runtime compilation and the authentic inspector supplied sufficient acceptance; no standalone spirv-val claim is made.

No forest rendering, gameplay, Options FPS, normal white-world cause or frame-dump fault resolution is claimed.
