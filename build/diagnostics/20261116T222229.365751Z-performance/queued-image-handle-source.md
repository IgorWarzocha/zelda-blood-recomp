# Queued image-handle source evidence

The prior required fragment `7e3de7d9aedd734f2954e0d81562487bf4288138f84094b8de17b1f3b247e81f` has fifteen sampled-image instructions. Eight use direct C2 words. Seven reuse three loaded values through R2UR and UMOV:

| Uniform handle | Global load PC | Source GPR | R2UR PC | UMOV PC | Image PCs |
| --- | ---: | --- | ---: | ---: | --- |
| UR10 | 1296 | R16 | 1664 | 1952 | 2000 |
| UR12 | 1312 | R20 | 1712 | 1904 | 1968, 2160, 5536 |
| UR14 | 1280 | R22 | 1632 | 1936 | 1984, 2144, 5552 |

All three addresses use the C0[0x520] driver storage root, with scalar selection computed from C4[0x84], C4[0x88], and C5[0x2ec]. Masks, addition, conditional selection and a shift by five introduce no fragment-varying input. The original source has eight global reads and no global stores/atomics or storage-image operations. This bounds the fragment to at most eleven handle values **if** runtime resolves the original input generation. It does not establish the actual queued values or the whole draw's write permissions.

The current admission path discarded every register producer and enumerated the compatible mapped catalogue. A typed catalogue is a set of alternatives, not an executed selection. Schedule deduplication means descriptor counts also differ from physical image counts.

## Implementation boundary

Ampere retains per-consumer source facts only after CFG convergence. Unknown writes/joins clear loaded-word witnesses. A loaded witness retains the immutable expression at its original load; later register renaming must not rebind that historical expression. Only invariant CB/constant/group terms, one exact CB64 root and a non-nested pointer enter these witnesses.

NVN requires all active sources to lack shader writes, checks full attachment backing and CPU aliases, and evaluates through existing queued `Words` authority. It accepts only singleton results and rechecks the queued write revision. GPU-patched indirect C0 fields remain unknown. Every stage refresh re-resolves recovered inputs. Missing or conflicting authority retains Opaque; original resource, mapping, counter, null, fault and completion checks remain.

The first implementation reads existing authoritative CPU captures or already-completed ordered scalar receipts. It issues no new GPU read or guest operation. GPU-only unresolved input remains a limitation.

## Validation

Runtime commits: Ampere `1b146e893a7d6d7713787f8e7ee625d7752386ab`, NVN `aef0603c0e3a4a3cd51f929bef8028383664b62e`. Both were formatted with rustfmt `--edition2024 --config skip_children=true`; every touched handwritten Rust file is below 500 lines. No build or GPU validation was performed by this agent at this checkpoint.

The adjacent inspector script authenticates the one original source, runs the existing analyzer once with a 55-second / 1 GiB bound and checks the exact seven consumer→load mappings. Run only after the integrating owner supplies a built analyzer and permits its CPU window. Private source files and full inspector output remain local; publish only the script and compact result.

The 6b capture had no per-draw scene/admission receipt or queued UBO/global snapshot at the terminal stall. It does not independently join that final stalled draw to this source. Its recorded physical allocation pressure and CPU visibility failure are separate observations, owned by the resource investigation.

## Coordinated inspection command

Use the integrating worktree's analyzer after its build passes. The command below
writes private captured inputs and full analyzer output only to the selected
persistent diagnostics directory. It performs no GPU or game work.

```sh
python3 build/diagnostics/20261116T222229.365751Z-performance/queued-image-handle-inspect.py \
  --analyzer /absolute/integrating/worktree/target/release/ampere-spirv \
  --source-root /home/igorw/Documents/zelda-rust/build/profile-rust/shader-cache/native-source \
  --output /absolute/persistent/diagnostics/queued-image-handle-analysis \
  --runtime-source ACTUAL_INTEGRATED_SOURCE_COMMIT
```

Inspect the compact `result.json` and the existing runtime recovery receipt before
claiming that this source's opaque handles were narrowed. The inspector verifies
static producer retention; only the real draw verifies queued authority and
physical working-set reduction.
