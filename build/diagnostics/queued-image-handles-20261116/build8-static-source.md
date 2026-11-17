# Build 8 queued image-handle source validation

**PASS: all seven expected image-instruction → global-load mappings were retained
for the authenticated real fragment.** The analyzer exited successfully in
50.683 ms. This validates the new Ampere source-provenance path on the previously
required source; it does not establish NVN queued-value recovery.

| Identity | Value |
| --- | --- |
| Integrated source | `6c9dbb867a933f672eb2ca10df8e5adeb737ee76` |
| Compiler identity | `3e11663cc18f06fa7eec3abea78d7e0deefa54b30906cf325cfc2f7921d4df93` |
| Analyzer SHA-256 | `5a86edf3553197e128a217d0ee37dad85cccdb64378fe89cf30e3e749b18fc89` |
| Fragment source | `7e3de7d9aedd734f2954e0d81562487bf4288138f84094b8de17b1f3b247e81f` |
| Original source | `82c7b6a87fed223bc5d79854cb098440a3ecb63df966491301b808e8c610c113` |
| Original file SHA-256 | `7fbcf363fdab1852b99db2a2f38a1e3a03687fe63869298090a94609981bf281` |
| Inspector result SHA-256 | `5eeeb16cf893970f2abd6a6812cfd0d008372d7a44dc0b86b9091d3a3e56a39e` |
| Private inspection SHA-256 | `5af3c7fbc670b58583627acd1df4d8eb187021cc1d7ffcf7a0da2e02a4d18897` |

| Image instruction | Expected load | Observed load |
| ---: | ---: | ---: |
| 1968 | 1312 | 1312 |
| 1984 | 1280 | 1280 |
| 2000 | 1296 | 1296 |
| 2144 | 1280 | 1280 |
| 2160 | 1312 | 1312 |
| 5536 | 1312 | 1312 |
| 5552 | 1280 | 1280 |

The single analyzer invocation used the existing `ampere-spirv inspect` command
with a 55-second wall limit, a 1 GiB child address-space limit and a 16 MiB
per-output-file limit. The full 177,804-byte inspection and captured inputs remain
local to the integration diagnostics. This receipt contains only identities,
source instruction offsets and the observed result.

PR #142's source retention is demonstrated by this inspection. Build 8 compiled
the integrated PR #143 consumer successfully, as reported by the integrating
owner. Runtime receipts must still show that queued authority accepts the
selector values and that real image preparation uses the narrower working set.
No game or GPU acceptance is claimed here.
