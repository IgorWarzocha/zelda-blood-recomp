# Accepted CPU publication reservation lifetime

Source checkpoint: 6d18ed092a958a0b09cd2f06193d6c84e1e54942, based on caf14cb00d031f2bdf519c1ea5d08bed3e9fbb72.

Cancelling input preparation destroys its CpuAccess consumer before the completion worker necessarily finishes a submitted CPU publication. Previously, the publication retained a numeric reservation ID but no owner of that reservation. The existing completion check could therefore find its ID missing.

The repair gives each accepted publication one Arc lease on its exact existing reservation. Descriptor probes retain nothing. The unique consumer still publishes its original CPU source-release effect when dropped. Its entry survives cancellation only while an accepted publication owns it; final lease drop removes an orphaned entry. Completion clones share the lease, and failed or incomplete completion retains the original submitted owner.

Ordinary reservations acquire no new allocation. No range is widened, no guest body is executed on cancellation, and no PTE, guest ticket, event, or fault frontier is advanced by either Drop. Existing physical proof, fault validation, canonical application, guard/texture followups and exact-ID checks remain on their original owners.

## Checked ownership boundaries

The receipt records every changed source identity, unchanged complete-function checks, and Run44/base/source blobs for the surrounding completion and shutdown owners. It covers counter overflow before mutation, descriptor probes, accepted admission, consumer cancellation, completion cloning and requeue, final-lease lock order, poison, and the absence of a Coordinator-to-submission ownership cycle.

Formatting and whitespace checks passed. No build, test, synthetic input, game, or profiler was run. Root owns compilation and actual-run acceptance.

## Run44 limit

Run44 ended with graphics: Argument after an owned stop. Its incident has no throw site, reservation ID, command, or completion epoch. The filename timestamp is assigned after joins and report assembly, so its proximity to SIGTERM does not prove cancellation causation. This source-proven gap is repaired independently; the exact Run44 cause remains unconfirmed. The observed forest was still white and unusable.

The prior bounded incident receipt is commit ff82a2f1c3f85f3ede550b85f2b43b0b10eb3991, path build/diagnostics/run44-stop-argument-20261117/ownership.json. This directory contains metadata only; raw logs, incidents, captures and guest payloads remain private.
