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
Use the original Source identity retained in `native-direct/*.origin`, rather
than a pipeline fingerprint or an artifact identity. The `configured` line
reports the selector count and whether input-authority capture is enabled.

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
| `input_lineage kind=binding` | Stable diagnostic watch ID for the original shader, slot and guest range. This grants no byte authority. |
| `input_lineage kind=cpu-capture` | Checksum and zero classification of exactly the CPU bytes normal capture already read. Partial ranges remain separate. |
| `input_lineage kind=accepted-program` | Original native program and available shader source attribution at an accepted submission receipt. |
| `input_lineage kind=accepted-access` | Current canonical pool and range, original guest range, read or possible write, and conditional status. |
| `input_lineage kind=authority` | CPU copy, unchanged CPU witness, canonical copy, accepted GPU authority or same-prefix pending GPU authority for that exact fragment. |
| `input_lineage kind=accepted-image` | Original native access point and image subresource for a selected image or an integer view of compressed storage. |

Join `watch`, `source`, `pool`, `cpu`, `image` and `batch` identities. The numeric
`source` in accepted records identifies the sealed native program. Its
`shader_sources` field carries the separately selected original shader identities.
An empty shader list means attribution was unavailable. It does not mean that the
program contained no shader work.

The collector reprojects newly discovered watches against a retained plan's
original mapping rows. A plan created before the fog consumer first appears can
therefore still identify a later refill. It does not renew or modify mapping,
source-stamp, byte-authority or completion proofs.

## Interpret coverage

The collector adds no guest-memory acquisition, GPU readback, wait or pixel
substitution. CPU checksums describe captured CPU fragments. They do not reveal
the values produced on the GPU. A possible write behind a GPU condition is not
proof that the condition passed. Join accepted receipts to the existing physical
completion and fault evidence before claiming a completed chain.

Geometry events have separate limits of 4096 initialisations, views and direct
selections. Parameter nominations are limited to 128 distinct bindings. Accepted
programs retain at most 512 selected accesses, authority fragments or image rows
per category. The metadata stream stops after 16384 events. Explicit truncation
means coverage is incomplete, never that the omitted route did not execute.

Keep the logs and original game inputs private with the capture. Diagnostic CPU
work can affect timing, so use the normal route separately for displayed-FPS
acceptance. Layout and queue-order fixes still require the actual descriptor,
original producer and consuming operation. Do not substitute prior colours or
infer an array layout from dimensions alone.
