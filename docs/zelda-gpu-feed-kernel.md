# Guest scheduling on the graphics producer path

Trace the oldest blocked graphics prefix to the exact event or address predicate, signal occurrence and signalling worker. Distinguish work before the signal from thread wake, virtual-core admission and the following native enqueue.

## Scheduler ownership

- [Address signalling](../kernel/src/address.rs) checks the actual guest word and wakes the selected address waiters. One waiter takes the direct route. Multiple waiters require the current priority and original ordering rules. [Wake](../kernel/src/wait.rs) makes a continuation eligible, rather than completing its graphics work.
- [Scheduler drive](../kernel/src/drive.rs) expires waits and sleeps, handles preemption and settles eligible continuations. A resumed continuation still needs core admission and its original register result. [Native gate](../host/src/native_threads/gate.rs) samples the wake generation before polling, then parks or returns the completed continuation.
- [DispatchLease](../kernel/src/dispatch_lease.rs) answers only a live owner inside the last driven horizon, clipped by the next timer. Yield services take the fast route only when the core's waiter row is empty. An eligible waiter returns to the kernel's priority decision. The lease does not advance time or authorise extending a grant.
- [Timers](../kernel/src/timers.rs) retain one indexed deadline per guest thread. Due membership comes from deadlines and publication preserves creation order. A no-deadline address wait such as the observed one is not a timer release.
- [Host waits](../host/src/native_threads/wait_host.rs) subscribe before their last producer check, release the virtual core and reacquire it before continuing. The OS stack remains parked. [Wake generation](../host/src/native_threads/wake.rs) closes the check-to-sleep race. Notification requires a fresh producer check and is not a result or a visibility receipt.

## Removing producer delays

- Under the original lease, let an eligible native recorder service append to its own recorder without general bridge dispatch. Retain recorder incarnation, command capacity, guest effect ordering and the before/after lease verdict. An expired post-write lease must complete once without repeating the setter.
- Extend native call and register reuse only over reached regions with a proved target, loaded object, field effects and live scheduling and override admission. Unsupported or redirected execution takes the ordinary bridge path. Keep addressable entries, preemption and fault positions.
- Replace a polling loop only when its actual condition, writer and wake route are known. Subscribe before the final check, recheck after wake and preserve deadlines and observation order. A runnable continuation does not own its virtual core until admission.
- Keep slow host service completion with the original guest occurrence. Separate the result from the suspended core grant, and do not replace original guest wake or timer semantics with host worker order.

For a late signal, attribute the releasing worker's CPU time, runnable delay, callback transitions, lock waits and immutable input preparation. After the change, join the same producer to its signal, consumer, queue acceptance and first device use. Optimise wake delivery only when that interval is material.
