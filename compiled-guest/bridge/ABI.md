# Linking the guest execution bridge

Build the x86-64 Linux GNU release archive with
`cargo rustc -p guest-bridge --release -- --print native-static-libs`.
Link `libguest_bridge.a` into the guest DSO after the execution and metadata
objects. Follow it with the native libraries reported by rustc. Keep internal
symbols local in the DSO version script and reject unresolved symbols.

- Export bridge `cg_enter{,_fused,_leased,_resolved}`, the seven
  `cg_fiber_*` functions in the existing version script, `cg_patch_table`
  and `cg_configure_patches`. The admission ABI remains version 4.
- Metadata supplies `cg_describe() -> *const Descriptor` (exported),
  `cg_lookup(u64) -> Option<GuestFn>`, `cg_patch_metadata() -> *const RawTableV2`
  and `rt_patch_on` (a writable byte array of length `max(count, 1)`).
  Patch table layout comes from `../src/image_abi.rs`. Keep the patch flags
  exclusive to startup configuration until guest workers enter.
- Keep `--wrap=_setjmp --wrap=longjmp` only for a link using frozen generated C
  execution objects. The bridge resolves those relocations itself. Do not
  link the C bridge, its assembly objects or its FP lane probe. A mixed
  census link needs the archive built with `--features fp-lane-census`.
- Native shims use `cg_native_entry` for ordinary entries and
  `cg_native_cont_entry` for entries that own setjmp sites. The exact register
  contract is in `src/continuation.s`. Both use `rt_dispatch(Cpu*)` with a
  published register file for external branches. A setjmp BL names an exact
  compiled callee and invokes it directly after linking the continuation.
  `rt_guest_longjmp(Cpu*)` consumes the SDK-restored
  guest PC and SP, and `cg_guest_fpcr_sync(Cpu*)` consumes the updated FPCR.
- `cg_guest_cpu_op(Cpu*, u32 operation, u32 word)` executes one admitted
  instruction against the published CPU. It returns directly and cannot
  invoke host services or switch stacks. Link the bridge built against the
  same lifter revision as the native objects; the bridge does not enable
  Cranelift.
- `cg_guest_fp_value_v2(u64 fpcr, u32 recipe, FpValueSlot *slot)` is a
  value-only slow path. The compiler initialises only the active operands in
  the caller-owned slot. The evaluator borrows those words and writes the
  low and high result in words 6–7. The bridge does not copy the slot. The
  recipe specifies the operation, width and active lanes. Link the matching
  bridge and native objects.

Host callbacks return stop, fault and reserved fibre targets as replies. Rust
completes their processing and returns an action before assembly follows
it. A native entry, not a Rust callback, owns each resumable frame. Never
invoke a switching or jumping gateway through a Rust guest-operation helper.

`cg_enter_resolved` borrows a sealed synthetic host-call table from the
receiving host. A live-grant slot selects its ordinary registration and optional
typed recorder operation together. An ordinary call or typed decline passes the
original registration in tag 1's second argument; direct targets and gaps carry
zero. A fibre rebind replaces the table with the receiving host's table. Older
libraries use `cg_enter_leased` or ordinary entry; they cannot opt into this
protocol or the pre-resolution recorder probe through the current loader.

## Optional original-call observations

A diagnostic archive built with `--features original-call-observer` also exports
`cg_install_observer` when linked with `link_guest.py --original-call-observer`.
Install once before any guest worker starts. The selector copies at most eight
original public function entries and a process-lived read-only callback.
It forces their full Cpu publication, then an assembly wrapper observes the
original call and ordinary return without entering another bridge Frame.
The observer cannot schedule, switch owners, mutate Cpu or guest memory, or
admit GPU/CPU pages. Its complete FP environment is preserved. A stop or
nonlocal jump may leave an entry without a return observation. Normal archives
omit the selector, gateway route and export. See
[the capture contract](../../docs/zstd-original-call-capture.md).
