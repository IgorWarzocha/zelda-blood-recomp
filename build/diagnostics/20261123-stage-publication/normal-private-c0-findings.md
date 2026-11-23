# Normal forest after private indirect-compute C0 qualification

## Outcome and clock qualification

The run completed successfully, but it did not recover the earlier normal FPS.
The exact clock-joined result is **1.996909482 FPS** for the original input
+77..107-second protocol. This is approximately 0.73% below the preceding
032409 normal result (2.011634847) and 11.28% below the recorded 2.250741842
baseline. These observations do not isolate the effect of one change.

Run: `20261123T042013.850936Z-performance`. Source:
`61bd1e73f20c768181c8782ecd784d44557a8eeb`. The runner and late profiler exited
zero, no shutdown escalation was needed, the host was gone and automatic power
policy was restored. There were no native artifact-compilation rows or fault
markers. The root observer recorded the forest HUD/Talk view with bright
foreground particles in window 185. That observation is not a broad rendering
correctness claim and does not resolve the older intermittent pool4036 incident.

The controller observed input completion at monotonic
`110379019065963` ns. Twenty-one common guest frame IDs join the private
`present.counter` origin to the causal monotonic clock. Their offsets range from
`110320558106963` to `110320558107823` ns: an 860 ns spread, with median
`110320558107183` ns. The joined input origin is 58.460958780 seconds in the
private present clock. The controller's nominal elapsed origin is
58.534713601 seconds and has a 0.2-second polling bound.

The 73.755 ms difference crosses a logged endpoint in this run:

| Original input +77..107 selection | First frame / private time | Last frame / private time | Completion delta / elapsed | FPS |
|---|---|---|---|---:|
| Clock-joined | 3355 / 135483835142 ns | 3414 / 165029490833 ns | 59 / 29.545655691 s | 1.996909482 |
| Nominal controller elapsed | 3357 / 136565881746 ns | 3414 / 165029490833 ns | 57 / 28.463609087 s | 2.002557013 |

The selected window was not moved. Both results are retained in the
[clock receipt](normal-private-c0-clock-receipt.json); the joined clock determines
the primary comparison. No compilation log rows occurred between either pair of
endpoints or anywhere else in this run.

## First22 coverage

The later CPU/causal diagnostic was triggered after the normal FPS window.
Its initial 22 complete displayed intervals span frames 3423 through 3445,
`110489734928579..110501206126077` ns, or 11.471197498 seconds. The 22nd
completion is event 878738. All frame IDs are consecutive and displayed.

The complete trace has 1,570,270 event rows. Its footer reports 38 frames,
zero dropped records, zero missing GPU results and a completed collection cap.
There are no display issues or display limits. The
[coverage receipt](normal-private-c0-coverage-22.json) retains the 23 numeric
boundary records and footer; it contains no current pointers or game payloads.

## Publication and physical retirement

Counter snapshots have their own cadence. The following quantities cover their
actual sample spans, rather than being silently assigned to the exact displayed
endpoints. The full values, definitions and gauge extrema are in the
[publication receipt](normal-private-c0-publications-22.json).

Component snapshots span
`110489903922736..110501386756180` ns: 11.482833444 seconds. They begin
168.994 ms after the first display boundary and end 180.630 ms after the last.

| Component work | Delta |
|---|---:|
| Unchanged component lends | 58,159 |
| Publications | 221,184 |
| Changed-word writes | 23,243,644 bytes |
| Explicit initialization writes | 1,875,968 bytes |
| Total explicit host writes | 25,119,612 bytes |
| Buffer allocations | 457 |
| Recycled slots | 148,316 |
| Unretained fallbacks | 1 / 4,096 payload bytes |
| Retirement checks / busy results | 196,101 / 47,785 |
| Dormant products reclaimed | 14,012 |
| Expired or revoked dormant nominations | 16,599 |
| Busy / refused dormant callbacks | 0 / 0 |

The unchanged-component share is 20.82%. Recycling supplies 99.693% of slot
acquisitions. Explicit writes are 2.188 MB/s over the actual snapshot span;
fallback payload bytes are already included in those write counts. These are
host writes, not measured PCIe traffic or all-process uploads.

Conservative retained charge remains 268,434,432 bytes under the unchanged
256 MiB policy. Physical live buffer bytes range 51,161,344..51,353,856 and end
at 51,161,344. Retired bytes range 11,539,968..18,072,320 and end 16,930,048;
that inventory includes busy storage. The pending dormant index ranges
5,471..10,993 and ends7,082. These are sampled gauges, not exact high-water
marks; reclaimed counts do not mean that the same number of allocations or
bytes has become physically free.

This is close to the preceding 032409 normal run: it had 24,639,920 explicit
write bytes, 386 Buffer allocations, 146,856 recycled slots and 2 fallbacks over
11.326810516 seconds. The pressure collapse seen in the earlier cold mapped run
has not returned.

## Whole packets and original procedure handoff

Packet snapshots span 11.454037001 seconds, beginning 199.663 ms after the first
display boundary and ending 182.503 ms after the last. Whole-packet lends are
18,141 of 111,615 requests (16.253%); component reuse is a separate population
because a whole-packet lend bypasses component publication.

The first packet-rebuild categories are banks 52,692; empty 26,954;
material 5,985; layout 5,425; mutable 2,222; windows 196. Code, roots, driver,
hints, mapping and unretained categories are zero. Bank changes remain the
largest first mismatch, but the counters alone do not establish that those
current bytes can be reused or omitted.

Control snapshots span 11.476453580 seconds. There are 472 lending handoffs out
of 791 attempts (59.67%), of which 204 are partial. They lend 4,316 cells out of
17,351 recorded cells (24.87%); 10,241 attempted cells are declined. Length 510
and shape 13 mismatch counts can overlap partial successes and must not be added
to the handoff denominator. There are no budget, device or receipt declines.

The bounded book holds 7,155..7,770 pending cells and ends 7,543, with metadata
859,088..937,320 bytes ending 909,056. Seventy old nominations were evicted.
Current per-position handoff and dormant physical reclamation remain active
without increasing storage policy.

## Preparation cost and its limits

The [preparation receipt](normal-private-c0-preparation-22.json) sums only
complete matched spans wholly inside the exact first 22 endpoints.

| Late diagnostic span | Count | Summed time per displayed interval |
|---|---:|---:|
| Parallel shader preparation jobs | 54,052 | 136.244 ms |
| Queued-word projection | 42,555 | 11.582 ms |
| Preparation-owner wait | 101 | 1.417 ms |
| Cold-image preparation | 3 | 1.399 ms |
| Issue | 64,762 | 263.731 ms |
| Issue aliases | 65,120 | 102.206 ms |
| GPU park | 483 | 30.121 ms |

Parallel jobs overlap; issue contains other work, including alias work.
These figures must not be added to construct a frame critical path and are not
CPU timings from the earlier uninstrumented FPS window.

The independent CPU direct-IP analysis found 858 preparation-thread samples.
Material footprint/retention-accounting leaves are still diagnostic work during
the active causal capture, so they are not evidence for the preceding normal
FPS cost. The ordinary direct leaves include 13 physical admissions,
7 PhysicalUse clone-fold samples,7 uniform projections and6 Bank captures.
Those small leaf counts are useful source leads but do not establish a dominant
ordinary bottleneck; failed callchains and inlining prevent inclusive attribution.

No further publication change is justified by these counters alone. The
implemented [private-C0 consumer qualification](../20261123-scalar-bank-sqtt/private-compute-c0-proof.md)
still needs the matching after hardware sample to establish that the already
compiled readonly C0 load arms actually execute. This normal result supplies
successful-run and timing evidence, not that execution-path proof.
