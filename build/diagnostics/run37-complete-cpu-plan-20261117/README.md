# Complete CPU input plans

Source checkpoint 39d55819ea7a7bb0812e61be8419b48532adcb96 preserves an already complete, freshly selected CPU input plan directly. It does not cache a source verdict. The predicate runs after checked mapping, current queued cut, pool health, exact live-owner capture and fresh packet-input selection.

## Why the result is equivalent

The qualifying case is a positive-sized request with no live owner and one non-GPU capture covering exactly 0..size. The original algebra can only return that same part with an empty GPU complement. It constructs separate CPU and coverage vectors, and clones the immutable byte owner when the part is not a CPU delta. The new return moves the existing vector and immutable owner intact.

Mapped input geometry either retains an exact same-generation prepared span or performs the ordinary complete checked mapping walk. Full captured coverage therefore leaves no fallback gap and no reachable extra range error. Empty, partial, multiple-source, live-owner and completed-GPU cases use the original path. All downstream readonly, attachment-alias, physical-use, protection and lifetime checks remain.

The owner-before-packet ordering is unchanged. This matters because completion publishes packet invalidations before retiring a writer. Frontend and mapping publication still receive the existing fresh checks. No Plan, permission or absent-owner verdict is retained across commands.

## Actual measurement context

Run37 source f6da48994b7d34788ea701ddb8793e828656b28b has eight fully interior phase buckets from +45 to +85 seconds. Root retrospectively verified the saved Options images and the recorded input edges. The ownership receipt retains the exact source, log and scene hashes.

| Existing measured context | Inclusive wall time |
| --- | ---: |
| Native stage global admission | 4.370733 s |
| Native global binding admission | 2.395914 s |
| Native global logical plan | 1.330820 s |
| Input admission queued plan | 0.890926 s |
| Input admission lookup/reuse gates | 0.561192 s |
| Input admission seeding | 0.149005 s |

These nested populations are not additive. Input admission includes constant and other bindings, so it is not an exact global-only subset. The 0.890926-second queued-plan context includes all of its fresh proof and fallback work. The qualifying-path count and removable allocation fraction were not measured. Existing cumulative route meters establish complete and mixed CPU paths were exercised, but do not count this new branch.

The patch removes two small intermediate vectors and an avoidable Arc clone/drop in one case. It cannot be assigned the whole queued-plan duration. No FPS gain, A/V result or forest correction is claimed.

## Remaining global work

The larger owners still perform current source admission and logical-plan construction. Existing direct/complete/mixed reuse is already keyed to weak queued identity, exact mapping and source/copy revisions. The range-version tree is persistent, and pool overlap lookup is indexed. This work does not add another cache or treat those owners as full-history scans.

Logical planning still reads current CPU-owned pointer values, preserves unresolved alternatives and exact bounds, resolves the current catalogue, then normalizes and coalesces temporary intervals. Source alone does not establish the sort cardinality or allocation share. Further retention requires a proof for that owner and its concurrent invalidators.

## Validation boundary

The source was formatted and checked for whitespace errors. The modified constructor is identical between the main base and executed Run37 before this patch. Run37 also contains the independent earlier PR206 helper extraction, which this patch does not require or alter.

No test, build, compiler, game or profiler was run for this change. Runtime activation and performance remain for root-owned acceptance. Raw logs and guest payloads are not included.
