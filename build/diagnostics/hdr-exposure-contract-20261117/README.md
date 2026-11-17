# Authenticated HDR exposure input and ownership limits

The reference identifies the **same fragment**, not merely a similarly named program. Applying Hookshot's code_key algorithm to the authenticated original behind source 395c4a2c… yields 73320e720a317817, exactly the selector used by exposure_note. That function reads fragment user UBO slot 0, C3 byte 0x38, and labels it exposure.

The existing completed Run28 capture contains 1.0 at that byte. Its authenticated formula multiplies the combined inputs by this scalar immediately before the rational tone-map fit. The physical exponent at C3 byte 0x34 is 1.5. This establishes the scalar's role; it does not establish that the value should differ.

## Where the producer chain stops

Hookshot describes a GPU-written light-meter sum that the CPU reads and resets to zero. Its fixes preserve actual writeback completion before CPU access, the CPU reset when queued GPU work begins, and earlier GPU writes when later recordings refresh mirrors. A qualified CPU event can also publish newer frame inputs after submission. Those are exact ownership/order contracts, not grounds to force a replacement exposure factor.

The actual Run28 meter buffer, GPU accumulation source, CPU read/reset call and later UBO write have not been joined. The full recorded audit was checked against complete asset names for exposure, luminance, histogram, HDR and related stages; only the HDR composer matched among its 591 first-seen begins. This does not exclude an earlier operation, a different asset name, or work outside the audit. The known ab343 atomic pair belongs to depth conversion, so it is not relabelled as the meter.

The current NVN source already distinguishes physical query completion, guarded CPU publication and CPU-event source renewal. The inspected owner files are byte-identical to frozen Run28. No missing one-line guard or exposure bug is demonstrated.

## Time and image limits

Run28's full-resolution HDR input has finite RGB medians 6.3125 / 7.125 / 9, but high HDR values alone are not a correctness failure. The capture lacks the guest-handle-to-element mapping needed to assign both shader operands to physical input planes by identity.

Root's independent late Run27 observation shows about 0.1–0.2 guest presents per second with 5–6 second gaps. Many wall-clock minutes therefore represent few frames. The captured value 1.0 does not prove frozen exposure rather than early settling. Neither normal forest rendering nor performance is accepted.

## Files

- reference-key-join.json: authenticated original/code-key and asset join.
- contract.json: source paths, hashes, exact contracts, existing capture identity and unresolved producer boundary.
- run28-exposure-catalogue.json: bounded full-name catalogue join with explicit absence limits.
- asset-joins.json: the requested adjacent Gaussian full-pair identities and existing color-correction identity.

This checkpoint contains metadata only. Raw shader/image payloads and source excerpts stay private. No runtime change, build, compiler, game, profiler or new instrumentation was performed.
