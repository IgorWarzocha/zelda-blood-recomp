# Run24 manual metadata-audit activation

PR187 source3c5cb525 was integrated in Build24 source
ef410d1b0be0c874328e4c903ec6c4c2bc8940b2.
Host SHA256:
e59db9c7c0ca4e633b83dfe140fb09662f236dddf54bc7588296a821a89912df.
Compiler identity:
6ae4a7bda83433853420a3c6e24d6f147590cc158b2f95f069a6aa2ae845f6b7.
The followup fd305fcc changes wording only and was not part of the running binary.

The run manifest records the fixed manual policy and fresh paths.
The initial 465-byte audit header is authenticated in initial-configuration.json.
Both audit and causal markers were absent at that initial observation.
Root created only the audit marker at monotonic161931953636983–161931953667853,
after the separately configured300–360s post-first-present phase window closed.
The trigger receipt identifies a gray loading transition, not verified forest.

The audit closed at8192 records. activation.json records its final byte/hash/count
facts, beginning and terminal rows, and the trigger/configuration identities.
The first-seen inventory contains54 pipeline records and53 successful record-phase
rows. Its record success does not prove isolated GPU execution or image contribution.
No image input sweep was enabled, and WORLD_KEYS was absent.

READ_IMAGES=0 is not a guarantee of zero additional transfer work. Active audit
disables persistent exact-owner sharing and batch source-visibility preflight,
uses full-clear materialization fallback, and routes eligible tiled readback through
linear readback plus CPU retile. Normal choices resume after audit closure.
These pre-existing runtime decisions are documented by fd305fcc; no policy changes
were made in response to this measurement. Pre-trigger marker checks remain
diagnostic overhead. The pre-trigger phase and the active audit are separate.

The actual source-pair authentication, selected fog rows and capture input limits
are preserved in investigation/late-forest-image-20261117 at
b1dba8a19eca54530e3acb2a869b947ef71e3be1,
build/diagnostics/run24-metadata-audit-20261117.
The candidate enables the existing exact-source color0-before/after capture;
it does not attribute the pale world to that pass.
No private source bytes, SPIR-V, image planes or raw input prefixes are published.
No forest/FPS/audio-sync acceptance is claimed.
