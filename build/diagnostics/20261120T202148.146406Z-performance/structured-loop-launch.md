# Native launch during a full-profile compiler rotation

The loop-only candidate loaded on the desktop RX 9070 XT with native NVN, no legacy backend and FSR 4.1.1 enabled. The new compiler generation was cold. It compiled and installed all 131 selected compute products with no failures, including recovery from bounded optimizer allocation retries. It was still building graphics products at the 60-second preparation check. I stopped the run at 80 seconds to give the next GPU slot to the combined loop and scanner candidate with prewarmed requests. No guest present had occurred. This run does not establish scene correctness, fragment activation or FPS.

- Host source `68ca77d23dd2df3fd2ede9b76e25661e2e63feb0`, the loop change on desktop base `a06f92b7` with matrix enabled and no scanner changes. The clean server build ran in a 14 GiB scope with swap disabled.
- Host SHA-256 `eb9eb3bd184ff26b93bbae9acbe9cf644b612642df42706460a4a674cb96e885`, compiler `2a5bb4614ecb4e8a21685f57d19f685ec1365ebcc7255484bcc94500d77ad492`, guest library SHA-256 `9bf3a9004c2e0a6d0c9b702ce441c98635e9d01a2ce6680e6cc99aa01f24c9a3`.
- The runner verified the expected compiler and clean tracked source. Peak sampled run memory was 3.85 GiB with no cgroup OOM. The run-owned slice and children were reaped before GPU handoff.
