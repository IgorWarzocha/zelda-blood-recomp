# Shader window mapping loans

## Work and original owners

A stage invocation still captures its current shader input windows and access
flags. Its `StageSite` owns a resident publication, which separately retains
mapping geometry and publishes the current address directory. A changed
window used to rebuild an exact-range admission even when its original native
mapping had not changed.

The original native `Mapping` now retains its map-owner identity and insertion
ordinal. A `BindingRow` lends that one mapping's complete affine geometry.
After a successful dense, single-row coverage result, later contained window
ranges project directly through the original row. They avoid native map-tree
coverage lookup and exact-range admission/hash reconstruction. The current
requested interval and access still produce fresh exact physical uses and
current directory rows. An unchanged complete window product retains its
existing separate loan.

The stage retains only rows consumed by its current completed window product.
It does not retain a history of requested addresses or a second global map.
Sparse and multi-row coverage keeps the original exact-range owner, including
all original mappings and vacancy receipts. Adjacent affine rows are never
silently reduced to one owner.

## Qualification and lifetime

A row projection requires the same original native map owner and device
context, a row insertion no later than the consumer's admitted insertion cut,
and a live original mapping incarnation. The current nonempty requested range
must fit the row without arithmetic overflow. The physical offset comes from
that row's original backing span. This proves membership directly from the
original row, including when unrelated later mappings changed the broad cut.

Unmapping revokes the original row before publishing replacement progress.
Replacement at the same address cannot revive it. A refused loan follows the
existing exact coverage path, with its original sparse holes and errors.
Private, prepared, read-only and multi-row physical products cannot create a
`BindingRow` through this API. Existing guest mapping permissions are preserved.

This loan supplies geometry only. CPU observations, actual bytes, pending GPU
writers, aliases, descriptor scopes, pointer witnesses and physical completion
keep their existing authorities. It cannot make an old complete packet current
when invocation operands changed. Overlapping logical windows keep the same
precedence sweep and access union; disjoint windows retain their exact order.

Each packet's `PhysicalSlice` retains its original mapping and buffer through
the normal physical consumer. Replacing the stage's row retention does not
release those active leases. Failed or unretained publication drops the
candidate row set rather than retaining a partial address history.

## Retained metadata accounting

Physical backing remains charged at its original Buffer/Memory owner. The
existing publication Store reserves rounded backing size times five plus 256
bytes for each retained shader-data slot, shadow and slot metadata. Directory
imports keep their separate original backing charge. Row loans allocate no
new backing and cannot release either charge before its original owner ends.

The current Store has no separate metadata-credit API. Existing stage-window
exact-range maps and native Mapping objects have no owner-size accounting
path. The row vector's retained allocation is its actual capacity times
`size_of<Row>()`; unused row owners are dropped, while vector capacity is
reused until the stage publication retires. The two added Mapping fields live
once on the original Mapping allocation, never once per packet. This pass
leaves the pre-existing metadata measurement gap visible rather than adding a
new budget or making required guest mapping creation fallible. It does not
claim complete retained-metadata accounting.

## Evidence and remaining work

The original `20261124T032007.687842Z-performance` CPU profile retained 10,560
samples over 24.000802 seconds. `StageInvocation::packet` appears in 643
stacks across twelve metadata workers. Of those, 214 include `Windows::bind`
and 56 include `Preparation::binding_coverage`. These are overlapping stack
incidences, not call counts, exclusive time or a frame-rate result. The original
sample attribution remains private beside the implementation worktree.

Worker-local preparation counters aggregate at the existing detached-submit
summary. They distinguish actual successful loans from nominations:

| Counter suffix | Work recorded |
| --- | --- |
| `window_product_lends` | Unchanged complete window products lent |
| `window_product_builds` | Complete current window products constructed |
| `window_row_loans` | Exact requested ranges successfully projected from retained original rows |
| `window_coverage_queries` | Original native coverage attempts, including failures |
| `window_exact_lends` | Prior exact sparse or multi-row coverage lent |
| `window_row_admissions` | Dense single-row results retained from original coverage |
| `window_piece_uses` | Actual exact physical-use entries constructed |
| `window_directory_rows` | Current directory rows constructed |

The scoped host check passed at `229dd4a2` with Rust/Cargo 1.100.0 in
13.8058 seconds, using an isolated target and the granted 12-job/75% aggregate
envelope. Both host and NVN artifacts were rebuilt from this worktree; source
hashes matched before and after. The command and its cgroup ended cleanly.
All touched handwritten files remain below 500 lines.

The shared original Forest gate passed. Its 203 captured complete preparation
summaries include 1,242,779 successful row loans and 273,880 original coverage
attempts. The whole trace dropped 2,814 records, so these are captured coverage
lower bounds, not complete interval counts. No exact sparse or multi-row loan
was recorded. See the [combined qualification](raster-window-guard-qualification-20261124.md).
Per-execution directory publication, sparse and multi-row resolution, bank preparation,
material construction, geometry capture and physical consumers remain separate
work. This pass leaves the broad retained-mapping and device-supply checklist
items open and makes no displayed-FPS claim.

Sources: [native row](../nvn/src/map/row.rs),
[window owner](../host/src/graphics/guest_shaders/resident/publication/windows.rs),
[row retention](../host/src/graphics/guest_shaders/resident/publication/windows/rows.rs).
