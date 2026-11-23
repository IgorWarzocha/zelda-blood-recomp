# Persistent control nominations: observed pressure and correction

Run `20261123T024016.552255Z-performance`, source `80302a8c7a5f469350161f9772a0a8c095901259`, completed with exit 0. This was an RGP/profile-clock diagnostic run. It is not a normal-performance acceptance result.

## Coverage and clocks

The first 22 complete displayed intervals run from frame 3508 through 3530, monotonic 104848994764902 through 104863350287757 ns (14.355522855 s). The final boundary is record 954,098. The file contains exactly the producer's 2,000,000-record hard admission limit. `platform/src/frame_trace.rs::send` increments this limit before formatting/channel admission, and its writer writes the accepted strings without adding event rows. Therefore the 584,778 footer drops occurred beyond that accepted prefix. The first 22 frame IDs are consecutive, all displayed, and the selected complete spans have no unmatched ends. Full-capture coverage remains invalid: the footer counts 61 intervals while only 47 completion events survived.

Thirty matching player/causal frame IDs give a private-present-clock offset of 104269032092349..104269032252890 ns, median 104269032092729 ns. This observed spread includes the short interval between the two completion calls. The controller-observed input origin maps to 509.347262085 private seconds, versus 509.374967418 nominal elapsed seconds. Both origins select the same original +77..107-second endpoint rows: frame 3520 at 587276297350 ns and frame 3562 at 615809384987 ns. That is 42 / 28.533087637 = 1.471975292 diagnostic FPS. Sixteen native.artifact_compile log rows fall between those endpoint rows. Log position establishes contemporaneous compilation activity, not exact per-job CPU overlap.

## Sampled ownership results

Each cumulative family uses its own nearest available edge snapshots. None has a sample before the initial display boundary. Do not divide these deltas by 22 as exact per-display counts, or add snapshots together.

| Family | Actual span, seconds | Start/end offset from display boundaries |
| --- | ---: | ---: |
| Components | 14.496797469 | +204949519 / +346224133 ns |
| Whole packets | 14.567569960 | +209004061 / +421051166 ns |
| Control nominations | 14.474781439 | +185932180 / +305190764 ns |

Control nominations lent 3,080 products and 6,493 cells from 24,618 newly recorded local programmable cells. There were 472 whole-list-length mismatches, 28 other sequence mismatches, no device/receipt mismatches, and 115 budget refusals. The pending book held 7,383..7,909 cells and 775,256..882,848 bytes of nomination metadata. Those metadata bytes exclude physical products retained beneath the cells.

The component store stayed at 268,413,440..268,435,456 bytes of conservative retained charge. Actual dedicated publication-buffer backing was 51,367,936..55,303,424 bytes; these are not whole-process VRAM values. The window contains 69,563 publication-buffer allocations, 47,677 recycled slots, and 40,897 unretained fallbacks. Allocation here means a publication Buffer, not a Vulkan device-memory allocation. Of 1,007,480 bounded retirement inspections, 959,803 encountered a still-owned buffer (95.27%). An inspection can revisit one buffer.

Explicit host writes were 33,122,960 changed bytes plus 140,630,240 initialized bytes = 173,753,200 bytes, or 11,985,626.51 bytes/second over the component snapshot span. Fallback payload is already included in those terms. This is neither measured PCIe traffic nor GPU memory bandwidth.

Whole packets lent 18,142 of 114,691 indexed packets (15.82%). The first rebuild causes were banks 50,830, empty 29,435, material 5,581, layout 4,903, unretained 3,501, mutable 2,222, and windows 77. Source templates built only 10 times while recorder stage sites were built 31,020 times. Nomination persistence improved actual handoffs, but holding every dormant site's last physical packet exhausted the optional publication policy without closing stage-site reuse.

The existing `shader_invocations` spans contain 54,508 completed worker jobs and 42.075063072 seconds of summed worker wall time. Those spans overlap across workers; 1,912.50 ms per displayed interval is not serial latency or measured CPU time. This capture has no separate procedure/material/packet timer decomposition.

## Ownership correction

Commits `9f1cc66f` and `d00ae53d` retain procedure structure while making dormant input products reclaimable under the existing publication bound. An exact retired-control nomination owns a revocable receipt; its original StageSites lend only weak reclamation entries. The native store tries at most 32 owners per pressure attempt, keeps at most 16,384 entries including temporarily borrowed callbacks, and retries returned slots before allocating or falling back. A borrowed site declines immediately. All cached product destruction occurs after the reclaimed site's locks and all store/book locks are released. Consuming or evicting the nomination revokes its receipt. Current admitted StagePackets and Spans remain independent strong owners.

The control book now evicts its oldest unused nomination within the unchanged 8,192-cell/1MiB limits, rather than refusing newer candidates while obsolete ones persist. Within the original slot/range/generation/device receipt, only same-kind cells at the same current operation position are lent. Unrelated suffix lengths and other changed positions do not invalidate a surviving procedure. Every current Part, source/IO qualification, logical input, descriptor/mapping admission, first fault and physical receipt remains current.

Reclamation leaves StageTemplate/source/IO structure and DrawTemplate input/pipeline products intact. Native tape heap ownership is independent: Template → Run → Pipeline → Installed.heap → HeapPlan → ResidentHeap. Removing obsolete PhysicalPacket materials therefore does not remove the idle tape's only heap/schema owner.

These commits passed formatting, Python parsing and diff checks in the isolated desktop worktree. Parent-controlled builds and a subsequent actual normal forest capture provide execution/performance acceptance. No performance improvement is claimed by these source changes or by the profiled results above.
