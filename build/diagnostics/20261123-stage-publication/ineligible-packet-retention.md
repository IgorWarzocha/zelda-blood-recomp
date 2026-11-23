# Whole-packet proofs only for eligible products

## Original owner and removed work

`Publication::packet` previously constructed a complete `Identity` and an aggregate
`MappingProof` after every physical packet build. Its first branch explicitly
rejects whole-packet lending for a physical indirect driver patch or a mutable
first-group root. Its final branch also rejects retention when any root, bank,
directory or hint publication is unretained. The snapshots had no reader in these
cases. `Identity` also held immutable code identity, so simply omitting its
construction would have incorrectly reset all component owners on the next call.

The immutable `Facts` now owns the exact original `Arc<Source>`, `Arc<Artifact>`
and diagnostic mode. It qualifies the same structural facts and resets the same
component owners when that identity changes. `RetainedPacket` structurally owns
the physical packet, its invocation identity and aggregate mapping proof together.
It is constructed only after the existing eligibility predicate succeeds.

## Authority and lifetime

The aggregate proof's only reader remains whole-packet lending. Guest-bank
`Mapped::proof`, `Windows::proof` and `Lookup::proof` retain their original current
mapping and vacancy checks. All changed invocations still construct current
physical uses, null checks, holes, materials and selector bindings. Every returned
packet still passes through `StagePacket::admitted` with the current descriptor
and pointer receipts. Native capture, mapping, alias and fault handling are
unchanged. Recorded/submitted uses retain their original `Buffer` owners; dropping
an optional snapshot neither retires nor rewrites those uses.

This adds no cache, generation, history, budget or new permission proof. It does
not remove the whole-packet reuse path for eligible inputs.

## Measured scope and validation

The required Rust1.100 warm pair is baseline
`20261123T062812.515185Z-performance` and candidate
`20261123T055557.919588Z-performance`. Recovered worker stacks contain522 samples
under the original materializer and697 under the replacement publication owner.
The candidate's aggregate packet proof and identity-capture call sites account for
31 and19 samples respectively. Those counts cover all uses of those sites; they do
not establish how many samples belonged to the now-removed ineligible cases, and
are not an FPS prediction.

Rustfmt and `git diff --check` passed. No test, build or game was run by this owner.
The root owns the combined Rust1.100 build and real forest acceptance.
