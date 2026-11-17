# Wake the retained native admission request

The worker previously slept for 100 ms after every failed admission poll, so
permit-return notifications could not wake it. With fair request ownership,
retaining that sleep would add avoidable latency to every cohort handoff.

The VK change uses the platform request's bounded change-generation wait.
The original request, current live priority, visible wait report and owner
memory-pressure callback remain in the same loop. Every return from the wait
performs a new authoritative poll; only its actual permit enters the driver.

Queue cancellation/failure already publishes cancellation before wake_waiters
and releases the queue mutex first. The native-create permit and device/result
lifetimes are unchanged. ownership.json preserves those source boundaries.

Source checkpoint 82540b95bf39c896fe74928e6625a5605289df5f depends on platform
checkpoint 5e28e2f7179d38e49fea2cff4c297b11c9dc77cc (PR210). Formatting and diff
checks passed. No compiler, test, game or profiler workload ran here. Actual
startup/fairness improvement remains for root's real-run validation.
