# Inspect and isolate shader behaviour

Run these commands from the checkout. Keep reports, overrides and captures in
`build/diagnostics`. The tools need Python 3. A/B preparation also needs
`zstd`, `spirv-dis`, `spirv-as` and `spirv-val` on PATH. Mount checks and
trials need a Linux user namespace with OverlayFS support.

## Inspect original sample sites

```sh
native=build/profile-rust/shader-cache/native-source
python3 -m tools.diagnostics.shader_inspect --native-source "$native" \
  --source "$compile_source" --romfs-index "$romfs/index.json" --asset "$asset"
```

Use the full compile source key from an exact selection or the original key
with `--original`. Add more keys by repeating the option. The JSON gives each
sampled-image instruction's raw word, code offset including the graphics header,
handle operand, predicate field and comparison bit. With a decompressed
`--bfsha` or an exact indexed asset, the tool also lists FSHA 9 models,
programs, variations and fragment binding slots. It matches the original
control and code bytes, not a filename or short hash. Exit 2 with empty
reflection for a source means that archive did not supply an exact match.

## Prepare an isolated A/B

```sh
trial=build/diagnostics/terrain-foliage-ab
python3 -m tools.diagnostics.shader_ab prepare --native-source "$native" \
  --selection "$selection" --output "$trial" \
  --rgb 'Shader/TerrainGround.=0,1,1' --rgb 'Shader/Foliage.=1,0,1'
python3 -m tools.diagnostics.shader_ab overlay --output "$trial" --check
```

Use exact offline selection JSONL from the compiler and profile you intend to
run. Repeat `--selection` to combine rosters. By default, only requests with a
retained recipe that writes all three colour channels at the chosen location
are eligible. RGB tags change existing scalar stores, keeping alpha, depth,
interfaces and pipeline state. For a shadow comparison trial, replace the RGB
options with `--compare-zero "$compile_source=$pc"` for each original
register-register `FSET.BF.GT` site you have traced. This control forces the
comparison's numeric publication to zero and declines ambiguous matches.

The manifest records both fragment fingerprints, exact requests, canonical
artifact keys, recipes and any declined transforms. No overlay is published
after a failed transform unless you request `--allow-partial`. An override
changes a canonical artifact for every request that uses it. Recorded recipes
select candidates but cannot prove a draw executed.

The capture owner can replace `--check` with `--` and the same explicit
`run-game.py` arguments used for the baseline, launching through Herdr. Do not
pass `--profile`. The wrapper checks the fingerprints, locks the lower profile
against writes and uses a fresh writable layer for the diagnostic run. An
installed override alone does not prove activation. Match the captured draw's
request and fragment fingerprint against the manifest before attributing any
pixel change. Do not use an override run to qualify rendering or performance.
