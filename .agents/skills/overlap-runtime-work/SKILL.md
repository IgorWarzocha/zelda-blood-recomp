---
name: overlap-runtime-work
description: "Use when independent runtime work is serialised by discovery, locks, waits, batching or delayed progress notifications."
---

Group `nvn_draw_prepare_wait` by the requested slot before changing worker count or job size:

```sh
zelda sql RUN "select cast(substr(detail,instr(detail,'draw=')+5) as int) as slot,
 count(*) as waits, round(sum(end_ns-begin_ns)/1e6,2) as ms
 from spans where kind='nvn_draw_prepare_wait' and instr(detail,'draw=')>0
 group by slot order by ms desc limit 8"
```

`draw=` indexes a draw **or dispatch** within one prefix, not a frame. Slot zero recurs at every handoff. Check how often discovery restarts before blaming slow shaders. Later peaks at job boundaries can mean the recorder is waiting for a whole slab. Compare total wait per traced frame with recorder CPU and GPU idle time.

## Keep discovery ahead of recording

- In `execute_launch_window`, admit mappings once for the bounded window. Share that reader across discovery, workers and recorder. `nvn_preparation_owner_wait role=mapping_index` points to contention on the live map. Admission freezes mappings, not bytes.
- Start small only when the recorder has no backlog. Keep short runs inline. Once recording overlaps discovery, send full jobs and consume ready prefixes in guest order. A worker job, a discovery prefix and a Vulkan submission have different boundaries.
- Keep independent draw and dispatch preparation on `nvn-prep-*` and bulk drops on `nvn-drop`. Capture immutable operands across clears, copies, reports and barriers. Leave their effects, alias handling and Vulkan recording on the queue. Stop discovery at a wait or scene command that can yield or retry. Keep the retrying command reachable even at the end of a called list.
- Deliver discovery faults after earlier commands, including unfinished preparation. If speculative upload hoisting fails to resolve a mapping, retry at the ordered upload. Never raise that fault ahead of intervening draws.
- Feed an idle GPU at natural pass boundaries. Count dispatches as well as draws in `maybe_publish_prefix`. A CPU handoff alone never requires ending a render pass.

## Locate the actual waiter

For a shifting hot core, use `zelda bench --switch-events` and join `cpu_slices` to `threads` by TID in `zelda sql`. Clip complete on-CPU intervals to GPU gaps. Separate time before `batches.opened_ns` from recording and submission. The recorder may already be working on the next batch after `batches.ts`. To distinguish sleeping from waiting for a CPU, compare the same live thread's `/proc/PID/task/TID/schedstat` deltas: runtime first, runnable delay second, both in ns. Migrations alone don't measure lost time.

Use `zelda frames` to separate `host_park` and `nvn_sdk` intervals from `nvn_cpu_gpu_wait` spans. Follow the thread that can unblock the next present. Parked guest workers are often idle. For `nvnEventGetValue`, check `has_open_signal_for(addr)` after the atomic zero check. An unrelated pending signal must not force a GPU lock or flush. Keep slow work outside broad locks and recheck only mutable facts that could change before publication.
