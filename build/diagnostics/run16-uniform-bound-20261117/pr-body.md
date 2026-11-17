# Problem

Run16 executed a fixed Vertex read from C6 at byte 0x2a8 beyond its 192-byte queued user-uniform binding. The source and binding were consistent; treating every descriptor extent miss as missing coherent storage made the compatibility boundary fatal.

# Change

Return zero only for aligned extent failures in present, nonempty graphics user-uniform descriptors. C0/C1/C2, reserved C17, compute/global accesses, invalid banks, missing owners and alignment failures retain their existing fault behavior. Vector loads keep whole-range qualification and per-word fallback. The normal compiler identity includes all changes.

The paired NVN commit `3c93e4a50712d5e22dd2c9fba68ed80a5231fede` supplies the SDK's 256-byte effective extent and real queued tail bytes. This Ampere patch consumes that bound without padding or widening it.

# Evidence and validation

The receipt in `build/diagnostics/run16-uniform-bound-20261117/` authenticates the exact source/link identities and records the decoded instructions, binding join, reference basis and limits. NVN SDK disassembly supports extent rounding; reference backends support zero outside the effective bound. The Ampere console result beyond that bound has not been directly measured.

Formatting and diff checks pass; all touched handwritten files are below 500 lines. The bounded real-source inspector passed. The integrating owner passed Build17 and compiled the authentic Run16 typed request in a fresh cache; SPIR-V validation passed in 167.985 ms (11,716 words). Exact identities and bounded metadata are retained in the receipt. The CPU validator does not execute zero results; normal game acceptance is still pending.
