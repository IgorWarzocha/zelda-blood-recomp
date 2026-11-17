## Problem

A prepared shader artifact does not establish a ready native graphics pipeline. The captured seven-group to four-group interface case has an exact source-derived CPU candidate, but its observed draw state still needs normal native PSO preparation before first use.

## Change

After exact retained pipelines finish, derive one source-checked image projection for each eligible observed interface and replace one stage at a time in its original draw recipe. Preserve all other stages and fixed, vertex-fetch, attachment and shading state. Rebuild through the checked artifact store and ordinary native key, and publish readiness only after owner installation.

Sources, interfaces and observed states receive turns in deterministic order. Image hypotheses have a separate 256-submission quota and 30-second admission budget; metadata resolution is measured separately. They share the existing single-outstanding optional driver owner with the vertex family. Deadline cancellation joins raced/admitted calls and preserves whole-call memory credits.

Hypotheses never persist observed requests or whole-draw recipes, change live image admission or infer guest handles. Receipts distinguish generated candidates, checked products, actual queue admission, installed owners and work left by the quota/deadline.

## Dependencies and validation

Stacked on PR171 (CPU preparation), which depends on PR166 (shared projection API). The bounded historical proof and source relationships are in `build/diagnostics/retained-image-native-20261117/README.md`. Source rank 53 in the historical metadata screen is coverage context, not evidence of current admission or installation.

Formatting and diff checks pass; all touched files are below 500 lines. The integrating owner's Build18/19 passed with compiler identity unchanged. Run19 startup checked all 89 selected CPU projections (57 warm, 32 compiled). Native preparation checked 323 of 466 hypotheses: 226 exact keys were already installed and 97 additional pipelines were admitted and owner-installed. The 30-second deadline left 143 unattempted; no unavailable products or cancelled installs were reported. Metadata resolution took a separate 7.268 seconds.

The captured historical target was checked warm at CPU rank 62. Its exact prior whole-draw projection was native rank 123 and explicitly checked already owner-installed; full current canonical-byte equality and unchanged other-stage/fixed-state evidence are retained in `build/diagnostics/retained-image-native-20261117/run19-preparation.json`. This establishes checked readiness in the accumulated inventory, not new first-visit target installation, later gameplay consumption, a forest load or an FPS improvement.
