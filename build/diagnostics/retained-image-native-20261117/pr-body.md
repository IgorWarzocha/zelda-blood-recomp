## Problem

A prepared shader artifact does not establish a ready native graphics pipeline. The captured seven-group to four-group interface case has an exact source-derived CPU candidate, but its observed draw state still needs normal native PSO preparation before first use.

## Change

After exact retained pipelines finish, derive one source-checked image projection for each eligible observed interface and replace one stage at a time in its original draw recipe. Preserve all other stages and fixed, vertex-fetch, attachment and shading state. Rebuild through the checked artifact store and ordinary native key, and publish readiness only after owner installation.

Sources, interfaces and observed states receive turns in deterministic order. Image hypotheses have a separate 256-submission quota and 30-second admission budget; metadata resolution is measured separately. They share the existing single-outstanding optional driver owner with the vertex family. Deadline cancellation joins raced/admitted calls and preserves whole-call memory credits.

Hypotheses never persist observed requests or whole-draw recipes, change live image admission or infer guest handles. Receipts distinguish generated candidates, checked products, actual queue admission, installed owners and work left by the quota/deadline.

## Dependencies and validation

Stacked on PR171 (CPU preparation), which depends on PR166 (shared projection API). The bounded historical proof and source relationships are in `build/diagnostics/retained-image-native-20261117/README.md`. Source rank 53 in the historical metadata screen is coverage context, not evidence of current admission or installation.

Formatting and diff checks pass; all touched files are below 500 lines. No build, compiler or GPU/game run has been performed for this draft. Current production eligibility, exact native key matching, budget reach and owner installation remain to be verified by the integrating owner.
