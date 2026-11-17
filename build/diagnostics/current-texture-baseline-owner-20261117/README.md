# Current texture baseline ownership

The writer guard used a destination fact retained across a possible owner replacement. The candidate checks the current admitted texture after residency and mapped-owner refresh. A dirty texture with no canonical conflict baseline still fails.

## Actual failure

Run36 stopped while preparing storage image binding 1281, element 0 for compute source `b51d54fb…c369`, queue `0x134133020`, submission 115408, command 41211. The runner returned 1 without a root stop signal. The last observed image was black loading. The frame and causal markers remained absent, and no operation capture was produced.

The old guard proves that the original destination lacked a baseline and that the later owner was dirty. It does not record the later baseline byte count, shadow identity or exact alias transition. Nearby LRU counts are aggregate context. They do not prove that texture 38034 lost its baseline.

## Established source defect

`prepare_texture_residency` can call `adopt_texture_alias`. After exact backing/layout checks and fresh mapped-owner validation, adoption moves the whole texture to the destination. Its original canonical shadow, byte accounting and completion state move with it. The previous guard still used the missing-baseline flag calculated for the replaced destination.

The patch keeps that early flag only for fresh source observation. After residency and CPU-source admission, the guard reads the current texture's canonical byte count. Existing dirty owners without retained evidence remain rejected. No current post-write bytes are used to invent a conflict witness.

The later clean-writer capture was extracted unchanged into `textures/source/writer.rs` so the owning file stays below 500 lines. Its fresh CPU stamp recheck, canonical accounting and generation association remain in the same call order.

## Other owner transitions checked

New allocations start without residency. Canonical reclamation requires published-owner release before clearing the shadow. Discard and readonly GPU-source replacement detach residency when clearing the baseline. GPU import captures and inherits original canonical evidence and checks the CPU stamp before publishing dirty residency. Recorded writes mark the admitted owner dirty without replacing that baseline.

These source checks do not prove which transition occurred for the failed texture. The exact post-admission baseline remains the missing runtime fact. The candidate needs root source review and a coordinated actual run.

## Evidence and validation

`ownership.json` preserves executed source, host, compiler and private input hashes, the bounded failure header, exact source owners and the unresolved runtime boundary. The relevant source files are identical between executed Build36 and this branch's main base.

Rustfmt and `git diff --check` pass. The three changed Rust files have 479, 313 and 49 lines. No tests, build, compiler, game or capture were run for this candidate. The receipt contains no raw incident, shader, image, log or guest-byte payload.

Frame dump was configured from startup, which changes image sharing and import choices before the trigger. This run does not establish an ordinary-rendering failure. It also supplies no runtime acceptance for the untriggered D32 capture extension or any forest/FPS success.
