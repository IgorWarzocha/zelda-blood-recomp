# Reduce repeated shader admission and access control flow

The original Mesh program behind a large Forest cold-compiler retry spent most of its optimiser work processing repeated generated control flow. Sharing scalar global access bodies and hinted directory misses reduced its main function from 6,738 to 2,235 blocks. On the same original captured request, maintained `spirv-opt -O` fell from 4.020 to 1.455 seconds and from 2,583,104 to 764,648 KiB peak RSS.

These are bounded compiler replay results. They do not establish game performance, driver code shape or completed device work. The remaining Mesh memory requirement still exceeds the initial tool envelope slightly. The [pipeline preparation](fritchii-transfer-checklist.md#resource-and-shader-work) and [independent preparation](echora-transfer-checklist.md#work-supply-and-retirement) items remain open.

## Original work and ownership

The accepted Forest baseline is `build/diagnostics/20261124T011011.166517Z-performance`, source `b5679c8b339909db278ead17aee4645d0b4a5e1d`. Its cold preparation took about 453 seconds. Joining required graphics jobs to their original Source identified Mesh `50d1977d9d629220cd3cb3b4d16e8580ab69a98701f63a7353bd65c11f5ae2cd`. The original program has 2,144 instruction slots and 143 global `STRONG.CTA` loads. Vector admission plus ordered scalar fallbacks generate 699 address probes.

The accepted log records a 937,832-byte raw module and a successful retry after bounded allocation failure. An authenticated replay from accepted source `5a141c08d8f82d83c0ce3b8f8b60f1fc19022c39` reproduces the executable identity but emits 937,016 bytes. That 816-byte historical difference is unresolved. Every before/after number here compares the 937,016-byte replay with a candidate compiled from the same original request, rather than claiming byte-identical regeneration of the historical module. The later stopped FMA run `20261124T023311.435962Z-performance` is not a Forest acceptance and supplies none of this comparison's results.

The request comes from a retained graphics pipeline record. It includes the actual Mesh source, paired Task source and captured device specialization. It has no image, sampler or vertex-input bindings. Production canonicalization removes its unused fragment outputs. The replay uses the production request, Source and specialization APIs, keeps the original guest code and task pairing, and writes no runtime artifact cache entry.

| Identity | Value |
| --- | --- |
| Retained graphics request | `39c78a6b89e88e7cbd35cc69afcaf51e1d733e8a0eafe78615734828bfea0578` |
| Original archive program | `248bf4e720d9acad779791b2eafe5e908ae7b176febffdfd8d436dc7b0bed555` |
| Native paired Task | `e95a3931269a1e8b1ce4dd2c6c0e7128fa186ef65ea8d98584a65987c0a333e0` |
| Baseline compiler | `af472f7e91a8e438397f3cff918bceb3664e22c827a53954f9c237dc35715ef3` |
| Baseline executable | `b6e887a9a2877c833445a7adeadaed18e652f6fe95eff6ab7ca5debb51fd87dc` |
| Final candidate compiler | `2bd2898a52f1e4cfded58cc8bc5d947eb96d830608582f9a173eac75069e6a09` |
| Final candidate executable | `a20db5524b0597d5e76c2c39a7b81271a39c4ba8361fa2832b35abbdd767f37f` |

The whole-function global redundancy pass was the main cost. In the baseline it took 1.96 seconds and grew RSS by about 2.3 GiB on its first visit. The raw main function alone held 6,738 blocks for this mostly straight-line guest program. The existing stateless span search was already shared. The repeated hint branches and scalar success/fault branches surrounding each call remained in the caller.

## Changed representation

`ampere-spirv/src/emit/native/global_access.rs` owns one scalar global helper per width, signed-load, load/store and CTA-scope shape. Each original scalar component still resolves its own guest address and permissions at its original position. The helper receives the resolved physical address, original guest address, fault address, original site and incoming register bits. It owns the existing zero/alignment check, memory operation and fault-report call.

`root_hints.rs` folds the already-loaded hint comparisons into pure selections. Reverse priority preserves the first matching hint. A separate boolean records a match because a matching physical-zero sentinel must suppress directory fallback and fault at the access. No guest memory operation is speculated by these comparisons or address additions.

For sources whose existing policy already chooses a shared hinted lookup, `outlined_spans.rs` receives that match flag and selected physical address. It returns the selected address on a hit and performs the original full directory search on a miss. Directory pointer and count arguments come from immutable invocation-entry snapshots, so calling the helper on a hit adds no directory-entry reads. Small sources retain their existing inline directory policy. Unhinted adaptive lookup policy remains in its original owner.

The helpers request `DontInline`. SPIR-V defines this as a performance hint. The actual maintained-O outputs below retain shared functions. No claim is made about subsequent driver inlining. See the [SPIR-V function-control definition](https://registry.khronos.org/SPIR-V/specs/unified1/SPIRV.html#Function_Control).

## Preserved access and fault contracts

| Contract | Retained mechanism |
| --- | --- |
| Original source and modifiers | Decoding, original code, address computation and mode admission stay in their existing owners. |
| Load address overlapping a destination | The original base address is computed before any vector or scalar destination write. |
| Split vector access | Full-width vector admission stays in place. Its fallback resolves and executes components in original order. |
| Failed load destination | The helper returns the complete incoming 32-bit value on failure. It does not sign-extend that value. Earlier successful components remain written. |
| Signed byte and halfword load | Sign extension occurs only in the successful read arm. |
| Failed store | The helper reports the original fault without writing guest memory. |
| Memory scope and ordering | The helper calls the existing load/store emitters with the same width and CTA scope. Surrounding fences remain at the original instruction. |
| First fault | The existing reporter receives the original site, guest address, width and access. Its election and record ownership do not change. |
| Diagnostic register snapshot | When full fault capture is enabled, scalar accesses retain their original inline body and caller-owned register snapshot. |
| Hint priority and zero sentinel | The first match wins even if its physical address is zero. A matching zero never falls through to a later hint or the directory. |
| Helper SSA dominance | Only parameters, helper-local variables and module constants/types enter helper bodies. Root snapshot SSA stays in the caller. |

The source-level contracts above explain the transformation. Compilation and validation do not dynamically exercise fault arms or prove device execution equivalence.

## Bounded original-input qualification

All builds used installed Rust and Cargo 1.100.0 with separate private target directories. Verbose build receipts confirm compilation of this worktree's `ampere-spirv` and `shader` sources. The tool was `SPIRV-Tools v2026.4 v2026.4.rc2-0-gef96ed763`. The Mesh replay measured one bounded pass per representation, rather than a statistical benchmark.

| Representation | Source | Raw bytes | Main blocks | Optimiser seconds | Peak RSS KiB | Final bytes |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| Accepted-source replay | `5a141c08` | 937,016 | 6,738 | 4.020 | 2,583,104 | 609,568 |
| Shared scalar access and pure hint selection | `00f4e4b4` | 856,308 | 3,633 | 2.433 | 1,343,032 | 490,444 |
| Hint miss branch in shared lookup | `a873c3ca` | 797,716 | 2,235 | 1.455 | 764,648 | 440,228 |

Every row used the same maintained-O pass list with input validation and a final `spirv-val --target-env vulkan1.4` check. Each optimiser had an 8 GiB address-space bound for this comparison. The production budget and policy are unchanged. The existing large-CFG policy remains available for modules exceeding its 8,192-block threshold, but none of these three originals selects it.

The final Mesh keeps the scalar helper at four blocks after maintained-O. The hinted lookup has nine raw blocks and eight after optimisation. The emitted main function falls from 6,738 to 2,235 blocks, while the final wrapper contains 1,900 blocks. This is direct evidence of shared structure through the maintained optimiser only.

Two actual retained compute recipes cover every global operation kind/order pair observed in the 110-source compute inventory used for selection. They include plain and CTA loads, CTA stores, vector fallbacks and signed-byte loads. This is static shape coverage of that inventory, not branch or whole-game coverage.

| Original compute Source | Recipe | Optimiser seconds | Peak RSS KiB | Final bytes | Result |
| --- | --- | ---: | ---: | ---: | --- |
| `134e3fa1ef6850364f8e77136c1be83504702feecaaf6e4c4d825f43a61cfb18` | `native-direct/5c5915413319bbe4.compute` | 0.252 | 71,012 | 182,872 | Emission, maintained-O and final validation exit 0 |
| `30115ed41ca7085995f2542fa92a9c7b5b2d43ddd7eec940910e2eefc4e0dd8c` | `native-direct/75eaf89fac4ba42f.compute` | 0.653 | 112,692 | 317,396 | Emission, maintained-O and final validation exit 0 |

Unsigned-byte loads, halfword accesses and byte stores were absent from that inventory. Their existing typed operations are preserved by the helper implementation, but these three originals do not qualify those shapes dynamically. Full diagnostic fault capture also needs its own reached evidence when a real fault occurs.

The original Mesh tool envelope was 769,232,896 bytes of address space. The final replay's RSS alone was 782,999,552 bytes, and address space can exceed RSS. The conditional original-envelope replay therefore did not run. The change reduces the known cliff but does not establish that the initial bounded job now succeeds. No compiler memory ceiling, concurrency credit, subprocess lifetime, allocation fallback or optimisation policy changed.

## Private receipts and integration boundary

The durable worktree is `/home/igorw/Documents/zelda-rust-worktrees/shader-preparation-20261124`. Original input bytes and emitted modules remain private beneath `build/shader-preparation-private/`.

| Receipt | Purpose |
| --- | --- |
| `baseline-jobs.json` | Joins 1,907 accepted cold compile jobs to their original programs. |
| `mesh-selected-requests.json` | Retained pipeline/request provenance for the selected Mesh. |
| `baseline-build.json`, `baseline-optimizer.json` | Isolated baseline build, exact input/output hashes, bounded optimiser and validation exit. |
| `candidate/receipt.json` | First outlining representation at `00f4e4b4`. |
| `access-original-selection.json`, `access-original-corpus.json` | Original compute recipes and static kind/order inventory. |
| `candidate-hints/receipt.json` | Final source, executable hash, three emissions, per-child peak RSS, exact optimiser commands and final validation. |

The final private command was:

```sh
hc run --bg --name prep-hints-qualification -- python3 /home/igorw/Documents/zelda-rust-worktrees/shader-preparation-20261124/build/shader-preparation-private/candidate_hints_qualification.py
```

Its source guard requires `a873c3ca095227159b9760de908ee9da0665a26e` and clean tracked source. The isolated release build took 11.835 seconds. Herdr pane `t11t9` completed with exit 0. Every optimiser child was reaped before returning its measurement. The run slice `zelda_cpu-rund6e9f1b43188453899ac39ed1567e9ed.slice` was then inactive with an empty control group.

The [assembled cold Forest gate](reference-checklist-qualification-20261124.md) passed at source `5fe3ec9a`: all 248 compute variants installed, graphics preparation completed, visible Forest was inspected, and the host/compositor exited cleanly. Total cold graphics preparation was slower than the earlier run, so the bounded Mesh replay is not a whole-startup speed claim. Useful remaining preparation work includes the residual initial-budget retry, other costly original source classes, actual driver pipeline construction, warm misses and frame-path waits. The larger checklist items remain open.
