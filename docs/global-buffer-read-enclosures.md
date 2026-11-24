# Global buffer read enclosures

The Forest renderer planned reads over every declared uniform and storage range when it could not resolve a shader address exactly. A common fragment load already proves the private driver pointer and the unsigned width of its addend. Losing the scalar expression for the addend no longer loses that address bound. A common vertex load also uses a private driver pointer, but its offset depends on live uniform words. The planner can enclose that offset without reading them.

The source analysis keeps the original pointer candidates and distinguishes a complete address enclosure from an exact selected address. Ordered capture intersects a complete read enclosure with the original declared ranges. The resulting windows feed the existing native mapping, buffer hazards, alias and CPU seed owners. The shader still loads selectors on the GPU at their original instructions and checks each reached address and width. Mutable pointer hops, unknown origins, arithmetic overflow and unproved writes keep the conservative path.

## Forest qualification

Rust and Cargo 1.100.0 built the release host at `3725b11d`. Ten authenticated originals produced byte-identical SPIR-V in the direct compiler comparison. The Forest run verified the same warm compiler identity and Rust guest image as the retained control, with FSR Quality on the RX 9070 XT and no legacy NVN replay. The candidate reached recognisable Kokiri Forest. The host and compositor both exited normally.

The first 32 consecutive displayed intervals in `054737` and `111555` give this comparison:

| Measurement | Control | Candidate |
| --- | ---: | ---: |
| Global access plans | 74,300 | 74,173 |
| Full read fallbacks | 67,921 | 7,511 |
| Logical windows | 1,432,260 | 627,003 |
| Summed planned read coverage | 667.0 GB | 604.0 GB |
| Original submitted programs | 23,967 | 23,825 |
| Physically retired programs | 26,928 | 26,869 |
| Displayed FPS | 2.11 | 2.03 |

The 56% reduction in windows reaches native admission. For nine checked shader sources, the candidate's admitted read bytes and pieces match its narrowed plans. The largest source still covers about 15.9 MB per plan, but needs ten windows instead of about twenty-one. The summed planned coverage counts overlapping and repeated uses. It does not measure traffic.

Recorded mapped-upload issue volume was 192.0 MB in the control and 179.7 MB in the candidate. The hosts differ outside this pass, so neither that change nor the FPS movement isolates this patch. The candidate also recorded 48.0 MB of accepted CPU seed copies, 0.14 MB of direct writes and 550.5 GB of unchanged source coverage. The older trace did not record those seed counters. Unknown origins and the remaining broad enclosures still leave work to remove.
