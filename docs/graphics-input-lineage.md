# Original graphics input lineage

Use the bounded collector to join original texture geometry and selected shader
parameter ranges to the native programs accepted by the device. It writes metadata
to `game.err` from startup, independently of a later causal trigger.

## Select the real inputs

Run the ordinary supported game route with these environment variables:

```sh
ZELDA_NVN_TEXTURE_PROVENANCE=1
ZELDA_NVN_INPUT_AUTHORITY=1
ZELDA_NVN_INPUT_LINEAGE=SOURCE_SHA256[,SOURCE_SHA256...]
```

`ZELDA_NVN_INPUT_LINEAGE` accepts one to sixteen full native Source SHA-256 keys.
Read the original Source SHA-256 from `native-direct/*.origin`. The
`configured` line
reports the selector count and whether input-authority capture is enabled. To
keep one known parameter binding in scope, add an exact role, slot and size:

```sh
ZELDA_NVN_INPUT_LINEAGE_PARAMETER=storage:0:192
```

The optional selector accepts `uniform` slots 0 to 17 or `storage` slots 0 to 15,
with a byte count from 1 to 4096. An invalid value disables parameter nominations
and reports why. Texture selection remains independent of that parameter filter.

The source-selected collector records consumed uniform and storage binding slots.
Its byte lineage covers nominated ranges of at most 4096 bytes. Larger bindings
are identified in the log with `payload_limit=4096`. The current source owners
supply direct texture selections. A catalogue of deferred alternatives does not
establish which image the device selected.

## Join the records

| Record | Meaning |
| --- | --- |
| `texture_provenance kind=initialise` | Successful original texture incarnation, caller, pool, descriptor flags and selected allocation geometry. |
| `texture_provenance kind=view` | Original texture to native image identity, view format, mip and layer range, and compressed attachment scale. |
| `texture_provenance kind=selected` | A direct image row belonging to a selected original shader material. |
| `input_lineage kind=binding` | Original shader, slot and guest range. Sources sharing the same range share one diagnostic watch ID. This grants no byte authority. |
| `input_lineage kind=cpu-capture` | Checksum, original source epochs and zero runs of exactly the CPU bytes normal capture already read, including earlier seed or import captures. Partial ranges remain separate. |
| `input_lineage kind=accepted-program` | Original native program and available shader source attribution at an accepted submission receipt. |
| `input_lineage kind=accepted-access` | Current canonical pool and range, original guest range, read or possible write, and conditional status. |
| `input_lineage kind=authority` | CPU copy, unchanged CPU witness, canonical copy, accepted GPU authority or same-prefix pending GPU authority for that exact fragment. |
| `input_lineage kind=accepted-image` | Original local access point and image subresource for a selected image or an integer view of compressed storage. |
| `input_lineage kind=accepted-material-image` | The image and original region retained from the operation's ordered sampled or storage material use through acceptance. |
| `input_lineage kind=accepted-batch` | Accepted receipt and the same device timeline's already observed physical completion lower bound. This adds no poll or wait. |

Join `watch`, `source`, `pool`, `cpu`, `image` and `batch` identities. The numeric
`source` in accepted records identifies the sealed native program. Its
`shader_sources` field carries the original shader identities retained while the
collector is enabled. An empty shader list means attribution was unavailable.
It does not mean that the program contained no shader work. Unselected read-only
buffer overlaps are omitted. Selected programs and possible writers retain the
parameter access and authority records.

A CPU capture with `source=0` occurred in the ordinary capture path outside a
selected program. Join its pool, range and `stamp` to the later authority row.
`zero_runs` gives offsets and lengths within that captured fragment, for runs of
at least four zero bytes. It includes at most sixteen runs and reports truncation.

A material row labelled `qualified-surface` came from the original successful
operation-local surface selection. `full-material` records the complete admitted
binding when a narrower selection was unavailable. Neither label proves that a
conditional shader instruction executed. When exact image geometry cannot be represented, the trace reports `region=None`.
Each retained image observation keeps its original weak surface identity and
diagnostic budget through acceptance. It does not retain device storage.

The collector reprojects newly discovered watches against a retained plan's
original mapping rows. A plan created before the fog consumer first appears can
therefore still identify a later refill. It does not renew or modify mapping,
source-stamp, byte-authority or completion proofs. Canonical range nominations
also allow earlier ordinary seed and import captures to label their already-read
bytes. These nominations do not acquire memory or retain its allocation.

## Interpret coverage

The collector adds no guest-memory acquisition, GPU readback, wait or pixel
substitution. CPU checksums describe captured CPU fragments. They do not reveal
the values produced on the GPU. A possible write behind a GPU condition is not
proof that the condition passed. Join accepted receipts to the same timeline's
later `observed_complete` lower
bound and existing fault evidence before claiming a completed chain. The lower
bound may lag actual completion. It does not verify a shader fault verdict by
itself.

Geometry events have separate limits of 4096 initialisations, views and direct
selections. Parameter nominations are limited to 128 distinct bindings and 2048
canonical
range projections. Accepted programs retain at most 512 selected accesses,
authority fragments or image rows per category. Each native image has independent
prefixes of 128 local-access events and 128 material-use events. Those budgets are
charged only after acceptance, so repeated sky-cube attachment work cannot consume
a compressed volume's later material-use prefix. Geometry-log truncation does not
stop tracking newly realised selected images. The metadata stream stops after
16384 events. Explicit truncation means coverage is incomplete, never that the omitted route did not execute.

Keep the logs and original game inputs private with the capture. Diagnostic CPU
work can affect timing, so use the normal route separately for displayed-FPS
acceptance. Layout and queue-order fixes still require the actual descriptor,
original producer and consuming operation. Do not substitute prior colours or
infer an array layout from dimensions alone.

For raw CPU inputs, use `ZELDA_NVN_INPUT_AUTHORITY=1` with a short, settled
whole causal capture. No shader selector is necessary. Join `nvn_input_watch`
by accepted batch, original pool and conditional status to the issue cut.
It counts page occurrences and dirty harvests from the actual first-touch
observations of admitted buffer inputs. Synchronous pages already have a
broker write-admission path. Asynchronous pages still use page-table scans.
Neither count is unique storage, native stores, broker trips or transferred
bytes. The separate, bounded `nvn_input_authority_range` samples attach the
original role, caller, mapped backing and stamp. Do not attribute every page
in a pool to a sampled role.

`nvn_input_watch_range` covers admitted CPU holes of at least 1 MiB when
one async scan covers the whole page envelope. It reports the exact envelope,
raw pool, original CPU mapping and largest attributed role fragment. Count
`uses` separately from unique page coverage. Dirty observations, exact staged
byte counts and the first changed byte range come from the ordinary cut. The
sample does not prove which guest instruction first wrote the page. Records are
folded by accepted batch, geometry and sampled reader. The bounded collector
favours larger ranges and reports omitted occurrences separately.
