## Why

A submitted deferred CPU publication keeps a numeric reservation ID after its input preparation can be cancelled. Cancellation drops the preparation's CpuAccess and removes that ID before the completion worker necessarily reaches its existing exact-ID check.

Run44 reported a bare graphics: Argument after an owned stop, but its incident does not identify the throw site. This PR repairs the source-proven lifetime gap without claiming that it caused Run44.

## Change

- Retain the existing reservation with one Arc lease when its exact recording epoch and consumer ID are accepted for publication.
- Preserve the consumer's original publication-on-drop effect. Cancellation removes the entry only after every accepted publication releases it.
- Share that lease through existing completion clones and requeue paths. Descriptor probes and ordinary reservations acquire no new allocation.
- Preserve physical/fault/canonical validation, missing-ID errors, exact ranges, guard/texture retirement, and guest completion behavior.

## Validation

Read the full affected owners, cancellation, completion/requeue, and final-drop paths. Checked retention overflow before mutation, lock ordering, poison, and the absence of an ownership cycle. Rustfmt and git diff --check passed; all five touched Rust files remain below 500 lines.

No build, tests, synthetic inputs, game, or profiler execution was performed. Actual-run acceptance is pending root integration. No rendering or FPS improvement is claimed.

Bounded ownership and Run44 evidence: build/diagnostics/publication-lease-20261117/ownership.json. Raw game payloads and logs remain private.
