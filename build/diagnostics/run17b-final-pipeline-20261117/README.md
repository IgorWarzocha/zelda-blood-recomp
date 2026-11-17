# Run17b final required pipeline: authenticated source boundary

This receipt joins the last required graphics job in stopped run
`20261117T041313.415155Z-performance`. It does not identify the producer of the
displayed white frame, and it does not establish the forest bottleneck.

Run source: `8afde239355d24d53bc152f6d5229c5cf83e7bb9`.
Compiler: `83efc967a97a79c94878897a27ab3b5841a551d2d6b669d1d854ea87e503630c`.
The full stopped log hash, host identity and selected lines are in
`provenance.json`; exact source, request and artifact authentication is in
`result.json`. No compiler, build, GPU operation or game was invoked for this
inspection. Private original bytes and SPIR-V are not copied into this receipt.

## Job and recipe

`DRAW_IDX`, queue `0x134133020`, submission 51097, command 18719 suspended for
required native graphics job 1083759. The driver admitted that job, returned
successfully after 685 ms, and the owner reported READY. It was not still waiting
for compilation when the later visual gate stopped the run.

The adjacent complete record is
`abbfc25460a24450cea136d6e60cdc7148c56727470dc1be6895ca2746e40dcd`:
two stages, 472 bytes, file SHA-256
`d2b7f508ead6022b0e28467630bb76de85ab87dce6059a1953cbd2c779c9807b`.
Its preserved write time, 1794889174689992624 ns, is the only recipe write in
the enclosing HUD interval 1794889174564–1794889175572 ms. The record checksum,
stage request checksums and exact 90,067-word sum independently agree with the
job. This is a bounded timestamp/identity join, not a program-ID-to-index guess.

| Stage | Exact retained request | Current canonical artifact | Words |
| --- | --- | --- | ---: |
| Vertex | `14bbe170ebc352ee0a783e59cee2cff67d5981b1dae4464e7756c195e6b6ce83` | `3f8bc70bfcb3833a7d9de5b6730b34881f1ad557ad72d9e7798ad39a7055ba4f` | 32,698 |
| Fragment | `d1c0b7cd25ea3972a12b6d126da769cf22c4f5a0067ed6371a0b0a4cb39db6d5` | `720578e3a1f253b22de4f5f0d5825328d209ead84544f6a21bfe6bb43f48bc0d` | 57,369 |

The source identities are
`1aad881fb7bdb945d673ef6a77f10020068e7db0145e1711e860bec6e0a5883c` (vertex) and
`3a1571edc3f65f407d34a2d3f9f25c8faa43e26343d20a27da235ad601f28b17` (fragment).
Their original-source keys and native-source keys are recomputed from declared
immutable extents. Artifact envelopes and payload fingerprints are verified.
The actual device requires wave32 for Fragment and retains wave64 for Vertex;
the corresponding cached artifacts both predate Run17b.

## What the original operation establishes

The record is an indexed triangle draw with a 24-byte vertex stream and five
vertex attributes. It enables depth EQUAL testing without depth writes, with
color format 122 and depth format 126. The vertex source has 392 instructions
and six texture samples through D2-array groups. The fragment source has 1,576
instructions and twelve samples through D2, cube and D3 groups. Both include
global reads and floating-point arithmetic; neither contains the global-store
or global-atomic instruction families counted by the inspector.

These facts describe a substantial geometry/material shading operation. They
do not establish a full-screen transition or exposure-meter producer. An
exposure-related consumer cannot be ruled out from these interfaces alone.
The receipt has no actual vertex/index values, draw-to-display dependency or
GPU interval for this command, so it cannot attribute the white image or its
wall time to this pipeline.

## Why the fragment uses BlockDispatch

The original fragment has a reachable unconditional `BRX R32` at native byte
offset `+0x3920`, preceded by an unconditional u32 load from immutable C1 at
`+0x3900`. The finite C1 entry set is instruction indexes
`[0, 915, 1017, 1116]`. Its guarded bare `CALL.REL.NOINC` at `+0x4f60` targets
`+0x4f80`, satisfies the PR159 mode mask, and has no preceding immediate caller
link matching the return continuation. The normal call-return recognizer
therefore returns no call map.

`SourceFlow::plan` traverses the reachable direct edges and declines the real
indirect branch. It currently does not consume the separate `ConstantTargets`
certificate. That certificate still bounds all legal entries for
`blocks::plan`, which selects basic-block dispatch. The exact lowered artifact
contains one `OpSwitch` with **39 guest-PC cases**, 773 Phi instructions and
57,369 words. It does not contain a 1,576-case instruction dispatcher.

`emit/dispatch.rs` executes the selected basic block. An ordinary fallthrough
branches straight to the next block label; branches and indirect transfers
update control flow. This does not unconditionally execute all 1,576 guest
instructions on every dispatch iteration. No dynamic iteration count or GPU
cost is inferred from the static case count.

No indirect-branch lowering change is proposed here. Establishing relevance to
the forest critical path requires an actual command/stage-to-GPU interval join,
its frequency and pixel/primitive workload, and evidence that this GPU interval
accounts for the observed long frame. Existing evidence instead points mainly
to replay wall time and low main-client GPU activity. A later controlled
comparison would also need to preserve the executed C1 load, faults, all legal
PCs and output correctness.

## Reproduction

Run the read-only helper from a persistent evidence checkout:

```sh
python3 build/diagnostics/run17b-final-pipeline-20261117/join_pipeline.py \
  --repo /home/igorw/Documents/zelda-worktrees/forest-runtime-image-integration-20261116 \
  --root /home/igorw/Documents/zelda-rust/build/profile-rust/shader-cache/native-source \
  --out build/diagnostics/run17b-final-pipeline-20261117/result.json
```

The helper authenticates only the selected recipe, two sources/requests and two
cached artifacts. It bounds each original/request to 1 MiB and each artifact
to 64 MiB. Its current canonicalization assertions are deliberately restricted
to these captured inputs. The receipt also hashes the exact frozen lowering
source files read through `git show`, without changing any checkout.
