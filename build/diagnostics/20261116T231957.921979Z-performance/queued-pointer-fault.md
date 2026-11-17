# Queued pointer discovery stops before the prior image boundary

Run `20261116T231957.921979Z-performance` used source `6c9dbb86` and ended with the original abort, exit `-6`. The accepted Kokiri load confirmation is recorded in `root-input-events.jsonl`. The terminal error is a Compute read fault in source `73d781…369`, instruction `+0x740`, at command 72556/229. The native guard withheld the command's outputs and completion. The adjacent JSON preserves exact identities and hashes without the 131,650-byte terminal diagnostic.

## What is established

The immutable driver bank gives C0[0x60] = `0x1af9b6580`. Authenticated source analysis retains the nested root C0[0x60] → load pointer at `+8` → read 16 bytes at pointer `+16`. The critical pointer operand is therefore `0x1af9b6588`. The terminal GPU guard reported the first failing four-byte helper access at `0x1af9c8050`.

The final ordinary pointer-availability log is sampled: it names the adjacent word `0x1af9b6590`, at `+16` in the table. That exact request has no queued CPU fragment, no retained GPU payload and no currently admitted native source; no readback was issued. It is not an individual observation of the critical `+8` operand. The selected-source follow-up must resolve that distinction.

This backing was usable earlier. Exact ordered readbacks were admitted for `+16` at command 72500/363 and for `+8` at 72514/369. In between, original resident CPU-write proofs rejected `NativeWrite`, and a preceding table instance lost several exact queued pointer words at command 72507/223. Run 7 has no unavailable-pointer log, although it also has occasional resident-proof rejection.

The prepared executable fingerprint is identical across runs 7 and 8. This source has only direct constant-bank image operands, so the newly added register-image tracker is inactive. These observations point to a difference in queued ownership history; they do not establish a shader regression or identify the exact lost producer.

## Ownership boundary still to prove

Existing ordered pointer readback and replay suspension work when an exact source exists. Their unavailable-source path must not be replaced with a physical-buffer read or later CPU RAM. Completion retains subscribed packet GPU generations under the same Shadow lock before retiring writers, so an unconditional completion wait is not a demonstrated repair.

The remaining question is the capture-to-retirement handoff: which original CPU history or recorded GPU generation should own the unavailable word, and why did it not survive until its consumer? The normal fault's sixth bound descriptor has no fresh provenance because the diagnostic retains only the first four bounds. The focused repeat selects this exact source to retain per-root observations and first-fault scalar evidence.

No previous missing-buffer or missing-image-owner error was observed. This attempt stopped before physical image pressure and the previous DRAW_MESH failure. It cannot yet accept the selected immutable-input lifetime fix, and it does not establish that the forest loaded.
