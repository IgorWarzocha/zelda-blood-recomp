# Run27 preparation boundary

The fixed final Run27 log contains one required compilation suspension and no logged CPU cold request or artifact-compilation job. Graphics ID 2948414 suspends DRAW_IDX on queue 0x134133020, submission 109040, cursor 2786. Its admitted 56,420-word worker returns successfully after 244 ms including scheduling/admission, then the owner emits READY. There are no later unresolved required driver jobs in this log. Every logged memory-credit wait precedes startup completion.

Startup checked 122 warm compute requests and 3,996 warm graphics requests, rebuilt 0 CPU artifacts, and completed the 2,297-recipe pass with 904 owner installations. Those aggregate owner counts remain separate from per-key installation. The later long white-world frames have no observed sustained compile blocker; their actual performance/correctness cause is not established here.

The sole matching-size new complete record in the enclosing HUD timestamp window is 6891d0a3de680cdbdcb293b33655ec8cb2bdc312378d7e6922f4c4fbb118fc76. Its two serialized request identities and source fields authenticate. Both request mtimes are older than Run27, but the current inventory contains only this one complete record for that exact request pair. Nine records share the original source pair with different requests; that does not prove specialization equivalence.

The live retention/queue messages omit the recipe hash. The record-to-job association is therefore explicitly qualified by source sequencing, size and the unique timestamp window; this receipt does not convert it into an exact logged per-key READY link. Current canonical artifact identities were not reconstructed. Worker compile_required=false is the absence of a PipelineCompileRequired error, not proof of a driver-cache hit.

Process and visual outcomes remain separate: result.json says ended/runner_exit 0; root-stop.json records the owned SIGTERM, and root-final-scene.json reports the unusable washed-out forest with HUD. No usable forest, 60 FPS or audiovisual-sync acceptance is claimed.

The merged area_loading_report ran only against the stopped actual capture. observation.json retains the fixed prefix hash, actual tool identities, exact queue/job/READY rows, startup boundary and outcome sidecars. The larger 3 MB full report remains private. No runtime/tool source, cache or policy was changed; no compiler, build, game, profiler, trigger/input or synthetic tests were run.
