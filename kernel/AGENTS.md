# Scheduler authority

Keep eligibility, ownership and wake publication at the kernel boundary. Publish
bounded capabilities that let an unchanged native owner continue without rescanning
all threads. Update indexes and invalidate affected capabilities at the transition
that changes their facts.

- Native preemption is cooperative (`InheritOnly`). Preserve TLR preemption-disable
  state, per-core scratch and the live owner's stop handshake before reassigning
  its core. Host worker capacity is separate from guest affinity and priority.
- A retained native grant requires the live owner and its original scheduler
  horizon. Yield and core queries consume that grant; eligible waiters send a
  yield back through the kernel priority decision. Only an actual scheduler drive
  publishes a new horizon.
- Maintain wait indexes on actual phase transitions. Sync waits follow the readable
  object's identity across duplicated handles and retain its incarnation. A wake
  makes the thread eligible; core admission and result publication still use
  their respective owners.
- Preserve creation order for due timers and sync wakes. Mutex, condvar and address
  signals use current raw priority followed by the original wait sequence.
  Condvar broadcast freezes that order, while mutex ownership and donation remain
  live facts.
- Re-evaluate preemption when priority, affinity or donation changes. Retain donor
  membership across a decision, and read each relevant native mutex owner on
  first touch in creation order. Keep donation evaluation nonrecursive and expose
  the changed dependency instead of broadly rebuilding unrelated scheduler state.
