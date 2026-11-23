# RGP executable-code inventory

## Scope and provenance

This inventory decodes the three closed baseline captures from controller
`20261123T002518.779696Z-rgp-controller`, using the actual Mesa 26.2.5
SQTT 1.6 code-object database, PSO-correlation records and AMD PAL 2.1 ELF
metadata. Exact capture sizes and SHA-256 values are retained in
`code-inventory.json`. The parser exports metadata only; shader bytes,
ELFs and ISA remain private.

Each capture contains 1,183 installed code-object records and a 201,414,888-byte
code-object database. Merging the three captures while preserving different
executable bytes gives 1,197 distinct records, 953 API PSO hashes and 2,302
hardware-stage symbols. The JSON is 760,912 bytes. A repeatable TSV export
is available from the tool and is not required for the join.

**This is an installed-code inventory, not evidence that every object executed
during a captured host-present interval.** The RGP event/wave observations in
`hardware-analysis.md` establish the selected shaders' executed cost.

## Verified expensive shader identities

| Baseline API PSO | API stage | Hardware symbol | Bytes | SHA-256 |
| --- | --- | --- | ---: | --- |
| `0x9a5996aeb1f7bca6` | Pixel | `_amdgpu_ps_main` | 428,540 | `d60600b4515924772283159ae5ba75923620dbdc9204eb2b70248e26754332c7` |
| `0x9a5996aeb1f7bca6` | Mesh | `_amdgpu_gs_main` | 33,500 | `bbaba5c9d1a075d477c1debd828438dce56c721036334262cf0b9b8cd1611846` |
| `0x9a5996aeb1f7bca6` | Task | `_amdgpu_cs_main` | 444 | `7042a228efbf4dd4e5d67453ddeaa7e7f56a0d5447e79e36cf2345584fecf3da` |
| `0x3cd22dc05fc51bde` | Compute | `_amdgpu_cs_main` | 192,692 | `5aa02336ed1bed7ae27426654fcd362bf251c9c46530bd7210489143f102ced6` |

These four executable bodies are unchanged across all three baseline captures.
The graphics pipeline is **task + mesh + pixel** according to its original
code-object metadata. RGP's displayed `vkCmdDraw(1,1,0,0)` label must not be
interpreted as proof of a literal one-vertex guest draw.

The pixel body has 120 VGPRs, 108 SGPRs, wave32, no scratch and no LDS in the
captured metadata. The selected true compute body has 96 VGPRs, 108 SGPRs,
wave32, 18,432 bytes of LDS and no scratch. These are compiled resources,
not observed occupancy or useful throughput.

The parser matched the pixel body exactly to the real RGP-to-RGA exported
`frame7250-draw469.elf`. An independent pyelftools read of that original
ELF confirmed the 428,540-byte size and identical SHA-256. The pixel and mesh
bodies each match only the hot baseline PSO; the tiny task body is also shared
with PSO `0x09226f6af74ab0d2`.

## Join the next mapped capture

Run the parser against a new closed capture and the pipeline map from its
**same process and diagnostic flags**, plus this baseline inventory:

```sh
python3 tools/rgp-code-objects.py NEW_TRACE.rgp \
  --pipeline-map SAME_RUN_PIPELINES.tsv \
  --reference-json build/diagnostics/20261123-forest-sqtt/code-inventory.json \
  --json NEW_CODE_INVENTORY.json --tsv NEW_CODE_INVENTORY.tsv
```

For each current code object, `mapped_owners` contains the current driver-hash
join to native recipe/artifact identities or compute source labels. Each current
symbol's `reference_api_pso_hashes` lists baseline PSOs with the exact same
symbol, byte count and SHA-256. This identifies unchanged hot code even if
capture-statistics flags changed the final driver pipeline hash.

The tool retains the supplied map's name, SHA-256 and PIDs. RGP's container does
not supply the owning application PID for this check; the controller must prove
the map belongs to the same process. It never treats a map from another run as
source attribution solely because a driver hash happens to match.

82 baseline PSO keys have more than one byte-level code variant in the collected
database. The inventory preserves those alternatives and per-capture record
counts. A driver hash alone is therefore not an exact executable-byte identity.
An exact byte match is positive evidence; a mismatch does not prove changed
guest semantics, because compilation or relocation can alter code bytes.
Current source ownership still comes from the same-run pipeline map.

## Validation and limits

The format parser and export check consumed the three original game captures
and the actual analyser export. No fabricated workload, synthetic capture,
additional game run or GPU work was used. The parser rejects unknown container,
ELF or metadata versions and bounds exported JSON to 16 MiB.

This tool does not decode SQTT instruction timing, wave occupancy or event
execution. It reduces attribution round trips; RGP remains the authority for
which event executed the code and how it behaved. Capture overhead and partial
host-present intervals remain separate from normal displayed FPS.

Primary format source:
[exact Mesa 26.2.5 archive](https://archive.mesa3d.org/mesa-26.2.5.tar.xz),
`src/amd/common/ac_rgp.c`,
`src/amd/common/ac_rgp_elf_object_pack.c`, and
`src/amd/vulkan/layers/radv_sqtt_layer.c`.
The independent ELF export uses AMD's documented
[RGP-to-RGA interoperability](https://gpuopen.com/manuals/rgp_manual/rga_and_rgp_interop/).

