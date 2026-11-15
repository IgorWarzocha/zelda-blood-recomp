# Captured exact shader transport comparison

Four actual requests from `20261115T015605.528337Z-load` were replayed on
`igor-server` using the same frozen `49bf89a` producer and separate empty
artifact caches. The benchmark invokes the selected production preparation
session, lease, mirroring, worker and artifact-transfer paths.

| Timed batch | Milliseconds | Requests compiled and validated |
| --- | ---: | ---: |
| Baseline serial transport | 2457.319 | 4 |
| Candidate concurrent transport | 647.490 | 4 |

The candidate completed this batch 3.795 times as quickly. These are **server
SSH loopback transport timings**, excluding setup and validation. They do not
measure desktop network latency, loading-screen duration, forest entry or FPS.
The small captured shaders were selected to expose transport overhead. This
single comparison is not a distribution of compile costs or a game benchmark.

Both runs emitted exactly four cold compile records. Rust validated every
received artifact against its actual source and specialization without
recompiling it. Result counts, fingerprints, artifact keys, complete artifact
file hashes and sizes matched across runs. `result.json` records the actual
producer, request and tool hashes, timings and comparison. The adjacent raw
worker logs, progress and quota records retain the underlying evidence. No
game source, shader cache or compiled binary is included here.

The producer was the existing committed binary under
`build/native-server-preparation/e4b206bb83185576ec576bb7c4c8a4adb32b159ab538d19ba2fc8c7c672e99c1/producers/49bf89a1109bf5d00016307652b212708b4fe0ad/`.
Baseline tools came from the source snapshot through `49bf89a`. Candidate
transport implementation is identified by its complete production module
hashes in the result record.

`tools/benchmark_cold_transport.py` takes the selected tool directory, existing
source cache, frozen producer, captured job metadata and original request TSV.
Run a baseline case, then pass its `result.json` to the candidate's `--compare`.
Each timed batch is capped at 30 seconds and their combined cap is 60 seconds.
The original target request is
`build/diagnostics/20261115T015605.528337Z-load/shader-server/request.tsv`.
`captured-jobs.json` contains the four selected request identities and their
original trace timing metadata. Outputs remain in fresh owned directories.
