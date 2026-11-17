# Native process stop ownership

This host-only candidate prevents a normal process stop from becoming a page-broker fault while other native continuations still need coherent memory to unwind.

Run35's authenticated root stop was followed by a retained Process(0) broker error and runner process-error / -6. The closed observation and exact timing are preserved in commit 8f25b73bc0afbcb2ec5f2c41d9160c0e99fd8af1 under build/diagnostics/run35-shutdown-20261117. The terminal PC identifies the retained stop result, not the pending page's faulting instruction.

## Result and lifetime contract

| Boundary | Result |
| --- | --- |
| Worker receives normal Process(0) | Request shutdown without writing shared failure. |
| Worker receives a real error | Retain the first real error, including during a concurrent normal stop. |
| Native callback returned a guest stop or error | Return its exact retained rest.error before interpreting the raw bridge reply. |
| Raw native flag is 1 and this Workers owner requested shutdown | Decode the host's request_stop(0) signal as Process(0). |
| Unconfirmed raw flag, another code or a real native fault | Preserve the error. |
| Pending page visibility | Use the original admission, generation checks, work completion and broker join. |
| Main exit reporting | Preserve existing join and error precedence before accepting Process(0). |

NativeGuest encodes request_stop(0) as a nonzero flag. The ordinary C stop check and fused dispatch copy that raw flag into the reply. Workers::shutdown is the sole host requester and always requests zero. Genuine guest Process(1) follows the earlier retained callback-error return and is never normalized.

The broker remains unchanged. No page is marked Ready from stop intent, no accepted visibility work is dropped, and real memory, graphics, poison and nonzero guest process errors remain failures. All worker joins precede broker destruction, with replay owners still alive.

## Validation boundary

Source review, rustfmt and git diff --check completed. No tests, builds, compiler workloads, games or live controls were run by this agent. Root owns the next real shutdown acceptance.

Root also reported a natural exit0 in unmodified Run37. The Run35 abort is timing-dependent evidence, not a claim that every unmodified shutdown fails. The candidate has no measured shutdown, frame-rate or forest-rendering improvement.
