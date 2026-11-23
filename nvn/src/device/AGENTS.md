# Accepted native command chains

- A Program remains one source, resource and semantic observation owner even when its Encoding submits an ordered chain of primary command buffers. Flatten the chain exactly once at queue submission; retain the complete original Program through the accepted physical receipt.
- Generated primary command buffers cannot execute simultaneously. Check every generated member for duplicates across the accepted batch and require the prior physical timeline receipt to have completed. Ordinary commands shared outside these exclusive members retain their existing rules.
- Diagnostic endpoint stamps bracket each complete original Program, including every interior command. Per-operation replacement is only eligible for a single ordinary command buffer; never replace one member of a generated or mixed command chain.
- `nvn_command_chain_submit` counts accepted Program owners and their actual primary commands, plus diagnostic endpoint commands. Fault-verdict and timestamp-epoch auxiliaries appended by Device::enqueue are outside those counts.

- Physical completion may return a whole-tape lease early only when its Compiled owner is exclusive and consumed into a non-submittable retired-source wrapper. Heavy source destruction can then run asynchronously. Shared or resubmittable Programs keep their original lease; completion does not consume query results or weaken the normal semantic ledger.

- Admit completed physical programmes once at the beginning of each ordered-linking cut, before retained tape lookup. This is a nonblocking timeline poll at the issue owner, not a wait or per-draw probe. Keep the ordinary helper-enqueue cleanup cadence for paths outside ordered linking.
