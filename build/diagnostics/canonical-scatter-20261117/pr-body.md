## Why
Queue input capture can read several canonical fragments under one current address-space owner. Its existing append API issues a kernel copy for each fragment.

## Change
Add an internal canonical append API that uses at most 64 ordered remote vectors and one destination vector into already reserved spare capacity. Each source keeps the ordinary readability and canonical mapping checks. Insufficient capacity uses the existing scalar append before processing later spans.

A short copy exposes only fully completed preceding spans and reports the first incomplete original address and size. A later mapping error is returned only after the already-qualified earlier prefix has been copied successfully. Failed or partial batches are never retried. The API creates no Rust byte slice over uninitialized spare capacity and grants no CPU visibility, publication or completion authority.

This memory-only PR adds the API. A dependent NVN PR will connect the existing canonical capture caller.

## Evidence and validation
The closed Run46 Options CPU profile has 46 flat process_vm_readv samples on the queue canonical-capture chain. It does not retain multi-span frequency or establish a saving. Linux man-pages 6.19 documents ordered remote-vector processing and byte-counted partial copies, including a partial copy within one vector. The desktop reports IOV_MAX 1024 and both installed Linux and libc headers define 1024; the existing memory batch limit is 64.

Source review and rustfmt only. No build, synthetic test, game launch or new profiling was performed by this agent. Root owns the combined build and actual acceptance.
