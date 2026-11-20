# TODO: Trace the remaining Kokiri ground-cover difference

Start at the auxiliary plant-list producer, not the canopy draws or rasterizer.
The [matched capture receipt](final-writer-input-receipt.json) joins producer
`6344c53d07706e30` to final writer `7650519f88e59b19`. Both producers ran
28 groups; their consumers received X455 (C) versus X394–395 (Rust).
Equal dispatch sizes do not establish equal inputs, and those totals alone
are not evidence of a compiler bug.

1. Use the matched save, Talk viewpoint and a **visible** Kokiri frame on the
   working native FSR Quality route. Match original shader bytes, not pass
   names. After physical completion, read the producer's writable resource 10
   at C0+0xb0 and its consumer's indirect operand in the same frame. The old
   C probe read resource 8; do not use it as the reference record count.
2. Compare the input candidate IDs and per-tile records before comparing
   totals. Pick one shared tile whose emitted records differ. Trace its
   first differing predicate, participating-lane mask, elected lane, reserved
   base and final store slot. Distinguish a legitimate resolution/LOD choice
   from a lost reservation, duplicate slot or earlier input difference.
   If inputs already differ, follow their writer rather than changing this shader.
3. Close with either an explained legitimate difference or a general fix
   verified on the same tile and matched scene with probes removed. Use
   production run `225933` as the restored Rust baseline; do not tune toward
   a hard-coded group count or claim FPS from a visual comparison.
