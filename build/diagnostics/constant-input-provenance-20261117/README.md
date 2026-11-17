# Selected physical-input binding provenance

PR217 adds bounded metadata linking a selected prepared stage’s physical inputs to the guest binding facts already observed by that same attempt. The existing completed Run30 HDR capture identifies the actual Fragment C3 bytes and exposure1.0, but its native buffer ID alone cannot identify the guest UBO or its producer.

## Frozen source

- Base: 040bb2a2263bedf3ae4e5fecfe9d86fc53494150.
- Initial source: 1d3555bbefd2c2c88cc333d642af745372be6682.
- Corrected source: f03dcfdafb0f29f7cfdcee8fed60f5c44e785d20.
- Branch: diagnostics/constant-input-provenance-20261117.

Root source review found that retaining the outer NativeContext Arc would violate the later native_launch uniqueness requirement. The separate correction takes an independent bounded projection and leaves that guard unchanged. The unfixed outer-Arc version was rejected in source review and never built or run. Root accepted the corrected source for integration; actual build/capture validation remains pending.

## Ownership and limits

The projection is created only when the existing physical-input gate is active, after the final root state has been allocated. It copies the Check’s source, stage, recording identity, root-state ID, and the original first four bound observations. Selected formatting checks source, native stage and root buffer again; mismatches and unsupported fork ownership are explicitly unavailable.

Facts are bounded during copying and formatting. Existing published producer/writer identities may remain shared; the mutable outer NativeContext is never shared by this capture owner. The metadata does not expand nested pipeline images or prior writer-input histories.

Each provenance observation covers only the original first physical span, clipped to the bound extent. It does not describe every span of a larger UBO. The selected byte range must be checked against that first-span coverage.

These are preparation-time observations. They do not by themselves prove which mixed source was accepted, an executed access, CPU publication, physical completion or pixel contribution. The original physical input and target tickets retain their completion and fault-validation authority. Upstream omission counters retain their original scope and cannot be treated as stores to a particular UBO.

## Validation

rustfmt and git diff --check passed. Touched Rust files remain below500 lines. No build, game, capture, shader compilation or test was run by this agent. Actual selected-operation validation remains pending with the integrating agent. No exposure value or rendering rule was changed.
