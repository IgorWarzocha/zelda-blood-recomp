---
name: overlap-runtime-work
description: "Use when independent runtime work is serialised by discovery, locks, waits, batching or delayed progress notifications."
---

Locate the real serialisation point before adding worker threads or changing queue sizes. Separate CPU preparation, Vulkan recording, queue submission, and GPU idle gaps using `perf.data`, `ZELDA_GPU_STATS=1`, and `zelda verdict`.

## Keep independent work off the hot frame thread

- **Non-blocking GPU/memory maintenance:** Never stall the calling guest thread on `vkQueueWaitIdle` or synchronous sparse binds when a timeline/deferred submission suffices. Bind newly touched chunks in one batch (`Space.catch_up` → `GuestMemory.share_chunks`) before submitting. RADV applies sparse binds before waiting on semaphores, so rebinding live ranges (`GuestMemory.tidy`) needs an idle GPU.
- **Overlap async compute with graphics:** Run host compute work such as ASTC decoding on a dedicated async compute queue (`AstcDecoder`) with narrow RAW hazard tracking against in-flight GPU writes (`gpu_writes`) so CPU-loaded RomFS textures never lockstep on the graphics queue.
- **Avoid unnecessary queue round-trips for host services:** Keep read-only or lock-free service calls (such as immutable RomFS reads) inline on the guest worker instead of bouncing through a single serial host IPC thread.
- **Parallel pipeline and shader preparation:** Keep shader translation and Vulkan pipeline creation off the present path; allow worker threads and the main path to steal ready work (`Shaders.prepare`) instead of sitting behind a global mutex.
- **Feed an idle GPU at natural pass boundaries:** Submit completed command-buffer prefixes without waiting for an entire frame when the GPU queue would otherwise starve, and avoid breaking render passes unnecessarily for CPU handoffs.

## Locate the actual waiter

For a shifting hot core or frame-pacing hitch, run `zelda bench --static --no-build --gpu-stats --profile-cpu` to correlate `gpu_stats` `sub_ms`, GPU bubble `ms/f`, and `cpu-profile-private/perf.data` samples alongside `present.counter` deltas. To distinguish sleeping from waiting for a CPU, compare the same live thread's `/proc/PID/task/TID/schedstat` deltas: runtime first, runnable delay second, both in ns. Migrations alone do not measure lost time.

Follow the thread that actually unblocks the next present. Parked guest workers are often idle. Keep slow work outside broad locks, check fast atomic flags before taking a mutex, and recheck only mutable facts that could change before publication.
