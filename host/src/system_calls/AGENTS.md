# Host system SDK operands

- Native SDK callbacks retain their original live CPU when they actually read
  or write guest memory. Admit GPU-owned source bytes through the graphics CPU
  publication owner before borrowing SharedSpace or system/account state.
  The ordinary memory access still validates its permissions and fault order.
- Permission and output-capacity checks are validation only. Admit actual stores,
  including partial stores that must preserve GPU-owned neighbouring bytes.
  Do not publish an unused output capacity or consume an operation twice.
- Keep completed state operations and output values across a visibility wait;
  do not replay a notification pop, account mutation or other side effect.
- Fresh private font allocations are CPU-owned before their address is exposed.
  They do not need a GPU visibility round-trip during initial construction.
