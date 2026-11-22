- Keep offline eventfd/poll and resolver models independent of real host sockets.
- Validate source/output bounds before observing guest bytes. Admit only actual
  guarded reads or stores through the native publication owner, before taking
  SharedSpace and outside network/SSL/kernel owners. Capacity checks stay
  permission-only. Preserve EFAULT and partial-output behavior; never replay an
  event transfer or poll operation after its effect.
- Per-fiber errno lookup reenters the guest with no owner lock held. Admit its
  resulting actual scalar read/store after that reentry.
