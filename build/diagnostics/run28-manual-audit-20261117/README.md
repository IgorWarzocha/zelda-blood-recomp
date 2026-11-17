# Run28 manual audit acceptance and postprocess catalogue

Build28 passed from 5f60bbe0b04f397db841af9d840785835aeb16e3 with the paired NVN and tools audit-limit changes. Root activated the existing manual audit after the HDR operation capture completed. Manifest and runtime header both declare **32,768 records**.

The stopped audit contains **31,271 records plus its header**, including **591 first-seen pipeline begins**. It exceeds the old 8,192-record limit. It has no TRUNCATED row: the ordinary runner budget ended the process before the configured limit was reached. The 32,768 terminal cap and accepted 65,536 maximum remain unexercised.

## Evidence

acceptance.json preserves build/source/host/compiler identities, exact manifest and trigger facts, final bounded audit/log hashes, process outcome and root's visual judgment. No runtime files changed for this checkpoint.

selected-pipelines.json retains a small source-labelled catalogue selected after reading the complete final audit. The authenticated HDR pair occurs at audit line 20,500. Its two sampled views have explicit image-view receipts; the color-correction pair is absent from this catalogue. First-seen observations do not cover every invocation or constitute a complete frame.

The earlier HDR capture is a separate boundary. It retains a bloom backing-envelope writer, but its full-resolution HDR input has an empty retained writer list with omitted history. Later audit source/view/storage observations cannot recover that missing exact generation producer. Existing capture metadata also lacks guest handles; image order and resolution are not a substitute.

## Acceptance limits

Root's final scene observation shows Kokiri Forest title and HUD with washed-out white world rendering. The retained runner result is ended, exit 0; root reports the stop helper found the host already gone and sent no signal. This is not usable forest, FPS or audio-sync success.

Operation capture disabled persistent exact-owner image sharing from startup. Active audit changes image routing further. READ_IMAGES=0, absent WORLD_KEYS, manual trigger ownership and bounded closure remain unchanged. Neither this run nor its record timestamps establish normal performance.

Raw audit, captured shader/image binaries and full producer payload remain private. Only bounded metadata and hashes are committed.
