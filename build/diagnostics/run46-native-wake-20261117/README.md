# Register actual native Wake sleepers

Source checkpoint: 20abb341c259f3adc4ac2824c0b25bda69dfe83e, based on caf14cb00d031f2bdf519c1ea5d08bed3e9fbb72.

Run46's closed Options CPU profile contains direct syscall leaves in Wake's unconditional condvar broadcast. These are CPU sample weights, not a count of notifications or blocked time; waiter occupancy was not captured, so the removable share is unknown.

The host-local change registers eligible condvar sleepers while holding the existing State mutex. The registration survives condvar release, predicate-loop retries, and mutex reacquisition, including poison recovery. Its stack RAII destructor uses only atomic decrement, so unwind cleanup adds no lock. Publications keep every generation and forwarding action, and skip only notify_all when no sleeper is registered. A later waiter must recheck that already-published generation under the same owner.

Nonzero registrations still use notify_all. Subscriber callbacks and stop forwarding remain unconditional and outside State. The original condvar calls, durations, stale-generation path, zero-timeout path, park statistics, Kernel/SVC transactions and PR110 return checkpoint remain intact. There is no new allocation, timer, runtime diagnostic mode, or log.

ownership.json contains the exact old/new order, race and cleanup argument, symbol-only sampled owner rows, and executed/base/changed source blobs. Raw profiles, maps and PCs remain private. Formatting and whitespace checks passed; no tests, synthetic inputs, compiler/build, game, profiler or live controls were run. Savings and real-game behavior remain unmeasured.
