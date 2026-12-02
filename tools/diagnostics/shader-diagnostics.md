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

## Verify selected driver pipelines after reopening the device

Run the matching host with `--prepare-pipelines PROFILE --selection SELECTION_TSV`
through Herdr. Use exact retained recipe keys from live demand evidence. The
TSV takes `graphics<TAB>RECIPE_SHA256` and `compute<TAB>RECIPE.compute` rows.

To verify the prepared products, open a fresh device with the same selection
and `ZELDA_REPLAY_CACHE_ONLY=1`. The host requires a selection in this mode.
Check the cache-only hit receipts and the final completion line. Exit 2 means
some selected products were unavailable. The same guard applies to Vulkan
utility pipelines, so preserve the driver cache used at startup as a
read-only lower. The probe verifies the selected recipes, not an unseen route.

To inspect RADV fragment epilog creation, select one single-sample graphics
recipe with no shading-rate attachment. Set
`ZELDA_DRIVER_FRAGMENT_PART_PROBE=1` and `RADV_DEBUG=epilogs` on the cache-only
run. Between the `nvn.fragment_part_probe` begin and end lines, the driver
prints `Fragment epilog` if it compiles a part. The probe records twice on the
same device without submitting either draw. A quiet second recording shows
same-device reuse for that exact output state. Reopen the device to check
whether the part survives a restart. The debug dump distorts timing.

To verify the original shading-rate mesh output without a retained recipe,
use `--authored-main EXEFS/main` instead of `--selection` against a profile
with a checked archive inventory. Run with `RADV_DEBUG=epilogs`. Expect
`Fragment epilog` between the `nvn.authored_output` prime and verify
markers, but not between verify and verified. The checked fragment exports
only the red channel. Vulkan forbids enabling alpha-to-coverage without an
alpha output, so the probe covers the sole legal host variant. It neither
determines the original NVN alpha state nor qualifies the game for play.

For a compiler change, `compile_route_shader_delta.py DIRECTORY PRODUCER`
builds a private shader layer from an observed route's `selection.tsv`,
`observed-requests.json` and the matching producer's `--plan-selected` output
`plan.jsonl`. Use `request-plan.tsv` for the frozen device facts, candidate
compiler ID and canonical source path. The result lists the checked artifact
files. It does not qualify any driver pipeline.
