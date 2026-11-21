# Native execution boundary

Keep useful guest execution inside the admitted native continuation. Carry its
original dispatch proof across eligible calls, and make the ordinary callback
the explicit boundary for work the negotiated capability cannot answer.

- C owns continuations and fibre frames. Rust callbacks return before a guest
  longjmp or stack switch; keep the unwind-described `native_entry.S` tail
  stack-bounded. Preserve the Call ABI when extending negotiated entry points.
- Use the receiving worker's complete host fenv for callbacks. ABI4
  `IntegerServices` and the separately negotiated lease service may avoid the FP
  transition only within their integer-only contracts. The lease service consumes
  the current worker's original owner, waiter and horizon proof, preserves the
  yield fence, and has no guest-visible effect on a miss. Memory, scheduler, guest
  re-entry and ordinary diagnostics stay on the complete callback path.
- Install checkpoint grants before a deferred switch and refresh capabilities
  when rebinding a fibre. Rebind clears grants and frame-local override verdicts,
  including when an address is reused. Timer reads consume the existing horizon;
  they never extend it. Keep legacy `cg_enter` separate from negotiated dispatch.
- `cg_native_leaf_admit` consumes an unexpired grant, a clear stop state and the
  current override verdict. Publish Cpu before ordinary dispatch on a miss.
  Retain eligible execution through the owner rather than repeating the complete
  host/guest transition to rediscover the same permission.
- Bind execution to the actual loaded library, generated inputs and routed entry
  inventory. Follow `tools/AGENTS.md` for exact frozen-object reuse and candidate
  construction. ExeFS hashes identify original images; changed lifted alternatives
  require regenerated `patches.h` and corresponding execution objects.
- Configure switches and scene pages before workers start. Scene presets use the
  v2 integer width/height pair. Override both fixed and scaled writers before
  allocation keys and ratios, preserve secondary views and NZCV, and verify the
  resulting HDR, depth and draw extents.
