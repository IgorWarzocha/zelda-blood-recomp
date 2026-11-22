# Native worker ownership and progress

Keep the current eligible guest running under its original scheduler capability.
Move independent host work to its actual owner and release scarce guest execution
ownership while waiting for a producer. More workers help only after that producer
can progress independently.

- Retain execution within the live owner's published horizon: the last actual
  scheduler drive plus its grant, cut short by the next timer. Consume the
  existing owner/waiter proof on a hit; a yield, timer read or non-driving call
  cannot extend it. Blocking returns and routed memory/IPC replies still drive.
- A negotiated recorder mutation consumes the receiving worker's original
  DispatchLease and stop/failure state before and after its bounded integer
  work. Reuse one timestamp for the worker epoch and host horizon at each edge.
  Return a shortened deadline without renewing either grant. If the proof
  expires after completion, drive the original continuation without repeating
  the SDK mutation; contention declines before effects to the normal core wait.
- Preserve completed SVC registers if core retention fails and resume from that
  result. Start a child worker before the parent can park behind it. Host owner
  contention must preserve guest core/priority eligibility when releasing and
  reacquiring execution; keep data-owner locks out of the producer's wait chain.
- Sample Wake generation before inspecting the producer. Register and recheck
  under the waiter mutex, retain registration through retries, and publish even
  with no sleepers. Forward subscribers outside the source lock. A wake is a
  reason to inspect the original producer state, not a replacement result.
- Suppress a redundant handoff only for the physical caller of that native kernel
  body. `Kernel::acting` and a later service-event wake do not establish that
  caller identity. Keep the original incarnation and retirement boundary attached
  to a retained capability instead of looking up a recycled address or handle.
- A routed SVC visibility wait releases its core without checkpointing a stale
  live CPU register file. Keep its completed Registers snapshot; the existing
  SVC exit copies the real response before its final checkpoint. SDK callbacks
  still use their original live CPU continuation.
- Normal Process(0) stop is successful shutdown. Return a retained callback error
  before decoding the host stop flag. Keep broker progress and page subscriptions
  alive through drain and join so accepted work can finish or report its failure.
- Attribute CPU to actual executed code and owned roles. Guest worker CPU includes
  host callbacks, SDK work and waits' admission machinery; summed worker CPU is
  not a serial guest-code budget. Inspect actual affinity and dependency edges
  before changing worker policy. Separate sampled USER CPU, kernel work and
  off-CPU waits, using the loaded artifact's symbols.
- Gate expensive trace arguments with `frame_trace::event_enabled(kind)`.
  Whole-mode traces intentionally omit fine checkpoint events; absence of those
  events does not prove absence of a wait or execution transition.
