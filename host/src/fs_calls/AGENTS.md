- Use the shared filesystem owner only for positional file reads and metadata
  queries that take `&FileSystem`. The guard keeps each checked handle and backing
  file alive for the complete backend operation, including EOF and error handling.
  Carry that admitted file through read chunks instead of repeating handle
  resolution or metadata validation inside the loop.
- Opens, closes, mount changes, writes, resizes, save transactions, flushes and
  directory cursor advancement retain exclusive ownership. Do not infer that an
  operation is safe to overlap merely because a lower-level method takes `&self`.
- Drop filesystem guards before accessing guest memory or kernel scheduling.
  Filesystem callbacks already release the guest virtual core through their host
  registry classification; backend concurrency does not change that boundary.
- Admit actual guarded CPU source bytes and output stores through the native
  publication owner before accessing AddressSpace, with no filesystem or kernel
  guard held. Keep output capacity checks permission-only; EOF and short results
  must not observe untouched output bytes. A guarded path-string chunk falls
  back to reached-byte reads, preserving NUL and first-fault precedence. Never
  replay a filesystem operation or a possibly partial guest store after waiting.
