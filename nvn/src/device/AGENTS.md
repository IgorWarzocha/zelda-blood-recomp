# Accepted native command chains

- A Program remains one source, resource and semantic observation owner even when its Encoding submits an ordered chain of primary command buffers. Flatten the chain exactly once at queue submission; retain the complete original Program through the accepted physical receipt.
- Generated primary command buffers cannot execute simultaneously. Check every generated member for duplicates across the accepted batch and require the prior physical timeline receipt to have completed. Ordinary commands shared outside these exclusive members retain their existing rules.
- Diagnostic endpoint stamps bracket each complete original Program, including every interior command. Per-operation replacement is only eligible for a single ordinary command buffer; never replace one member of a generated or mixed command chain.
- `nvn_command_chain_submit` counts accepted Program owners and their actual primary commands, plus diagnostic endpoint commands. Fault-verdict and timestamp-epoch auxiliaries appended by Device::enqueue are outside those counts.
