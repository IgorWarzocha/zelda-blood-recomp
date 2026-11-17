## Why

Wake publishes every generation through a condvar broadcast even when no continuation is waiting on that condvar. Run46's closed Options CPU profile includes this exact syscall owner; it does not record how many broadcasts had zero waiters.

## Change

Register eligible sleepers under the existing Wake state mutex and retain a stack registration through condvar release and mutex reacquisition. Publish every generation and forward every subscriber, callback and stop notification as before. Skip only the OS broadcast when no sleeper is registered; nonzero registrations still use notify_all.

Registration cleanup is lock-free on unwind and occurs under the reacquired state guard on normal or poisoned return. The original predicate, timeout calls and durations stay intact. No allocation, extra lock, timer or diagnostic mode is added.

## Validation

Read the complete wake, caller, scheduler and event-drain ownership paths and verified their blobs against Run46 revision 39090080. Existing PR110 fused SVC return handling is unchanged. Rustfmt and git diff --check passed; the changed Rust file has 179 lines.

No tests, synthetic inputs, build, game or profiler were run. Actual saving and runtime acceptance are unmeasured. Sample weights are not blocked duration, notification counts or a promised FPS gain.

Bounded ownership/order proof and actual source/sample identities: build/diagnostics/run46-native-wake-20261117/ownership.json.
