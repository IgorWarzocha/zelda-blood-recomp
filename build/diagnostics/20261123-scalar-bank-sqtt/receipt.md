# Qualified scalar-bank capture: installation proved, execution gate still open

Runtime source: `80302a8c`; diagnostic game: `20261123T024016.552255Z-performance`; controller: `20261123T024016.094279Z-rgp-controller`. Root reports runner exit 0 and restored original `auto` power policy. The diagnostic used SQTT and profile_peak; it is not a normal FPS result.

## Same-run target identity

The same process's native startup log joins Source `a982c9d94c112b852c166aaae8706e6b59b3766655b56065d0de8592dd7b52a1` to four newly compiled artifacts. Its diagnostic driver map joins those artifacts to actual installed PSOs, and the checked SQTT code-object inventory supplies executable identity. No previous-run PSO hash was reused as a source key.

| Current driver PSO | Artifact prefix | SPIR-V words | Native CS bytes | Consumption in startup log |
| --- | --- | ---: | ---: | --- |
| `6eed3560a4a123c0` | `b75c3f9366d28eb0` | 70168 | 211660 | Recorded |
| `0268c0d604448941` | `73c563e21b9aa2de` | 69747 | 211020 | Recorded |
| `f1fbe8094bc838de` | `ec637e823c80b296` | 70168 | 211468 | Not established by the selected consumed lines |
| `565c6ea979145e8c` | `aa0205bce53bab20` | 69751 | 210828 | Not established by the selected consumed lines |

All four code objects occur in all three captures. Each reports 96 VGPRs, 108 SGPRs, 18432 LDS bytes, wave32 and zero scratch. The baseline selected target was 192692 native bytes; the changed code is larger. Installed code-object presence and native-byte growth do not establish execution, runtime branch selection or performance.

`installed-targets.json` retains the complete artifact and executable hashes plus capture hashes. Process-local pointers and raw code are omitted. The private full inventory remains with the capture controller under `analysis/code-inventory.json`.

## Bounded execution check

RGP 2.7.1.13 opened all three actual closed profiles. The event-tree checks did not find the prior target's `(16,9,12)` dispatch. For frame10238, the complete executed-pipeline list also contained neither of the two consumed target PSOs above. Inspection stopped after the three intervals instead of inferring a scalar-path result from installed code.

| Capture filename frame | Overview interval | Queue submissions | Command buffers | Displayed GPU idle |
| --- | ---: | ---: | ---: | ---: |
| 10238 | 10.783330 ms | 4 | 33 | 0.37% |
| 10340 | 14.604400 ms | 13 | 45 | 45.57% |
| 10445 | 66.447360 ms | 3 | 87 | 35.13% |

These are individual host-present diagnostic intervals. They cover different work and are not complete guest-frame occupancy or FPS measurements. The first two overviews show 840 and 361 events respectively. The overview GPU-bound/CPU-bound label is a heuristic; this receipt uses the observed intervals and does not transfer that label to the whole game.

## Required next gate

The implementation checks CBUF flag bit31. C3 uses root pointer offset0x40 and flag0x4c; C5 uses pointer0x60 and flag0x6c. The immutable branch permits NonWritable typed physical loads; the mutable branch intentionally preserves the previous reader and memory operands. A next trace must catch a current mapped target event, show nonzero sampled hits on the qualified bank-data loads (distinct from always-scalar root metadata), and measure the resulting waits. A guest-backed C3 bank may legitimately take the mutable arm.

No executed SMEM claim, wait-cost comparison or performance gain is supported by this capture set. The current read-only eligibility and alias proof are documented in the earlier mapped-forest receipt. No further game, synthetic workload or device feature query was run by this analysis owner. All RGP processes opened for inspection were closed before returning GPU ownership to root.

Primary definitions: AMD RGP instruction timing and functional-unit metrics, https://gpuopen.com/manuals/rgp_manual/events_windows/ ; pipeline union duration and overview semantics, https://gpuopen.com/manuals/rgp_manual/overview_windows/ ; actual installed Mesa container source, https://archive.mesa3d.org/mesa-26.2.5.tar.xz .
