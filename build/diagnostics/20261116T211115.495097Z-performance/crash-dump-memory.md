# Post-fault memory growth during crash dumping

The stopped run `20261116T211115.495097Z-performance` failed its compute resource verdict before the later memory exhaustion. The desktop journal identifies a second, independent failure mechanism.

## Captured chronology

| UTC time | Actual receipt |
| --- | --- |
| 21:13:46.550 | systemd-coredump starts processing host PID 1619108 after SIGABRT. |
| At core collection | Captured status has `CoreDumping:1`, `Threads:40`, `VmRSS:9748752kB`, `RssShmem:5747824kB`. |
| 21:14:15.606 | Global OOM kills the same host; kernel reports `anon-rss:3756184kB`, `shmem-rss:17181736kB`. |
| 21:14:32.529 | systemd-coredump records the core and its retained process status. |
| 21:14:34.713 | The coredump service finishes after 47.923 seconds with a reported 14.4G memory peak. |

Allowlisted journal metadata and microsecond timestamps are retained in the adjacent JSON. The receipt excludes environment variables, core memory and mapping payloads; the core event retains only its first message line and selected status counters. These observations explain why 40 threads and sharply growing shared memory persisted after the ordinary GPU resources shrank. The eventual -9 process result does not replace the earlier recorded compute fault.

## Source mechanism and correction

The native CPU fault broker calls `std::process::abort()` when graphics visibility fails. This is fail-closed: a blocked native instruction cannot resume with unproven GPU bytes.

The memory owner creates sparse `guest-pages` memfds, with both an identity guest mapping and a read/write canonical alias covering each complete reservation. Before this change neither mapping used `MADV_DONTDUMP`. The desktop core handler is systemd-coredump; its observed parent filter is 0x33. Linux's default filter includes anonymous shared memory, and the coredump selection path treats unlinked-file shared mappings as that category. Core traversal can therefore access previously untouched shared pages while dumping the full guest reservations. The ordinary HostMap and Shared destructors only remove views and unmap; they contain no whole-map copy.

Commit `094fd0e` applies checked `MADV_DONTDUMP` when creating every guest reservation, including private ones, and every shared canonical alias. A failed exclusion unmaps the new view and returns a visible creation error. The change leaves live guest bytes, permissions, mappings, physical GPU lifetime and fatal abort behavior intact. It does not alter global coredump configuration. Host-owned objects and stacks remain available for ordinary crash diagnostics; explicit game captures remain separate.

## Evidence limits and next acceptance

The journal establishes that crash dumping was active during the observed shared-memory growth and that the core collector consumed substantial memory of its own. The source and Linux core mapping policy identify the sparse guest mappings as an avoidable population path. No per-page kernel tracing was added.

This agent did not build, run or induce a crash. In the next ordinary integrated run, inspect the guest mappings and canonical `guest-pages` aliases for the `dd` VmFlags marker; ordinary host heap/stack mappings should retain their existing flags. The compute pointer-discovery repair has separate runtime acceptance. Avoiding a crash-dump OOM does not establish that the original GPU fault is fixed.

## Primary platform references

- [Linux /proc documentation, core dump filtering](https://docs.kernel.org/filesystems/proc.html)
- [Linux core mapping selection, vma_dump_size](https://kernel.googlesource.com/pub/scm/linux/kernel/git/torvalds/linux.git/+/26b77009ee74f6122a067a4f9926ff6e09fffb94/fs/coredump.c)
- [Linux get_dump_page implementation and sparse-page notes](https://code.googlesource.com/linux/torvalds/linux/+/0d19d9e14687ff6f43d6c4806ace9ff682d7703f/mm/gup.c)
