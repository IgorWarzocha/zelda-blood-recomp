# Memory ownership and visibility

Carry the original mapping, range and generation through admitted memory work.
Separate metadata lifetime, CPU authority and physical producer completion so an
unrelated operation can proceed without taking the whole address-space owner.
Reuse established proofs within their scope and reopen only facts changed by a
mapping, permission, write or ownership transition.

- Arm native GPU ownership through `AddressSpace::arm_gpu_write`. Revoke PTEs only
  in newly guarded gaps, then harvest synchronous WP dirtiness or invalidate async
  PTE proofs. Publish and release the exact admitted pages of the original
  generation; a live alias or allocation alone does not establish CPU authority.
- Canonical aliases serve internal ownership transfers. Guarded atomic loads
  require the internal shared-alias SeqCst path's exact producer/publication proof.
  Keep that proof distinct from admission of an ordinary guest CPU access.
- Give bulk CPU copies their pins and NVN admission, then release AddressSpace
  across broker waits: even unguarded shmem may have missing PTEs. Locked guest
  pointer copies use nonfaulting kernel I/O. A typed shared-alias copy retains
  exact source/destination exclusion and cannot publish a destination page.
  Retained buffer neighbours validate their original proof before the store and
  renew it under their locks and the same AddressSpace loan. Record the CPU store
  while retaining PTE guards.
- Take AddressSpace before history. The broker's history path takes no AddressSpace
  lock. Preserve original generations before mutation, and publish historical
  bytes only after the complete admitted read; partial history cannot be supplied
  from newer RAM.
- Let unowned WP/COW progress independently of GPU admission. Return Pending and
  subscribe to the producer's notifications. Preserve same-page order through
  materialisation, then restore only the original generation after whole-page
  publication and its fault verdict. Keep the broker able to finish during drain.
- Synchronous write minor faults preserve COW, mark dirtiness and resume writable.
  Re-arm through the owned capture/harvest path; resuming write-protected repeats
  the fault. Promote to synchronous COW before GPU use while retaining registration
  of GPU-owned pages.
- Punch holes for shared decommit. Check `MADV_DONTDUMP` when creating guest
  reservations and canonical aliases, because core dumps can populate sparse
  guest memfds. Raw fork/clone paths that resume process-VM I/O must invalidate or
  bypass its cached PID; libc's child hook covers only libc fork.
