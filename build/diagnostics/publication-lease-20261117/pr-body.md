## Why

A submitted deferred CPU publication keeps a numeric reservation ID after its input preparation can be cancelled. Cancellation drops the preparation's CpuAccess and removes that ID before the completion worker necessarily reaches its existing exact-ID check.

Run44 reported a bare graphics: Argument after an owned stop, but its incident does not identify the throw site. This PR repairs the source-proven lifetime gap without claiming that it caused Run44.

## Change

- Retain the existing reservation with one Arc lease when its exact recording epoch and consumer ID are accepted for publication.
- Preserve the consumer's original publication-on-drop effect. Cancellation removes the entry only after every accepted publication releases it.
- Share that lease through existing completion clones and requeue paths. Descriptor probes and ordinary reservations acquire no new allocation.
- Preserve physical, fault and canonical validation, missing-ID errors, exact ranges, guard and texture retirement, and guest completion behavior.

## Source validation

Read the full affected owners, cancellation, completion and requeue paths, and final-drop paths. Checked retention overflow before mutation, lock ordering, poison, and the absence of an ownership cycle. Rustfmt and git diff --check passed. All five touched Rust files remain below 500 lines.

## Actual combined validation

Root's Build43 succeeded in 168.699 seconds from 5a862919e5646ac875fc8205f7b16714e09d06e2. All five PR222 runtime source blobs match that executed revision. Build43 also included PR223, so this is coordinated integration validation.

In normal Run47, root observed Options and title, then loaded Kokiri Forest. The scene remained white and unusable. Options meter median was 42.0 FPS across 106 interior samples. Returned title median was 74.6 FPS across 95 samples. No rendering or FPS gain is claimed.

Root sent the owned SIGTERM after the visual failure. The host was observed gone about 8.007 seconds later, with runner exit0 and no SIGKILL. This demonstrates one orderly combined run and stop. No retained event proves that cancellation overlapped an accepted deferred publication, so activation of the repaired lifetime path remains unverified. Run44's exact throw remains unconfirmed.

Bounded evidence: build/diagnostics/publication-lease-20261117/ownership.json and run47.json. The source commit remains 6d18ed092a958a0b09cd2f06193d6c84e1e54942. This follow-up adds metadata only. No agent build, tests, synthetic inputs, game or profiler execution was performed. Raw game payloads and logs remain private.
