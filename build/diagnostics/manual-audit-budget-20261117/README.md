# Bounded manual GPU audit budget

The actual Run24 manual audit exhausted its 8,192-record cap 5,106,847 microseconds after its first recorded observation. The retained header, terminal marker, manifest, trigger metadata and original file hashes are in `actual-cap.json`. These are CPU wall observation times, not GPU timestamps or proof of a complete pass catalogue. The root trigger receipt explicitly described a gray loading transition with forest unverified.

The runner now accepts `--gpu-audit-manual --gpu-audit-records N`, with an unchanged manual default of 8,192 and explicit range 1–65,536. Source validation rejects the override without the manual flag. The exact chosen value reaches the existing backend environment, announcement and run manifest. Runtime dependency PR194 only raises its accepted maximum/error text; the backend default remains 512.

`cli-help.txt` is actual output of `python3 -B tools/run-game.py --help` (exit0). Guard behavior was inspected in source; no synthetic tests, build, game, profiler, trigger or input was run by this owner. A larger budget has not yet been exercised. The integrating owner intends an explicit 32,768-record activation first.

The audit retains its existing activation and closure semantics. READ_IMAGES remains0 and WORLD_KEYS absent, but active audit changes image sharing, visibility preflight, clear materialization and readback routing. A larger budget can keep those diagnostic paths active longer. This is neither normal timing nor scene/gameplay acceptance.
