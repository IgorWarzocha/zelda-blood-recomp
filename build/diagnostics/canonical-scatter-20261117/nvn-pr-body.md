## Why
The queue-capture path already retains source proofs and a current canonical-memory owner, but its plain reader issues one kernel copy for every CPU fragment. Run46 recorded 46 flat process_vm_readv samples on that chain. The sample does not establish multi-fragment frequency or a performance saving.

## Change
Use the checked canonical scatter append API from PR225 only when at least two nonempty spans all have CPU addresses, every size conversion and prefix fits, and their exact sum equals the requested output size.

Qualification retains only immutable geometry. The original output reservation, backing and permission gates, current per-span canonical checks and final length check remain. Single-part reads, mixed physical backing and malformed geometry keep the original ordered loop. A batch failure maps the original first incomplete address and size to the same NVN memory error, and the whole private result is discarded.

There is no source cache, pointer cache, new CPU admission or publication change. Opening and closing capture stamps remain untouched.

## Validation
Source review and rustfmt only. No test, build, game launch or new profiling. Root owns the combined build and real-run comparison. This PR depends on the memory-only PR225.
