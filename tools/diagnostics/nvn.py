"""Queued address proofs, physical owner reuse and actual replay dependencies."""
from ._shared import logs, memory
from ._workload import replay_lines, workload


def collect(out, phase):
    if phase == "build":
        return logs(out, phase, ("nvn/",))
    data = workload(out)
    lines = memory(out)[:2]
    proofs = list(data["proofs"].values())
    if not proofs:
        lines.append("Root proof outcomes unavailable; compiler metadata is not proof of runtime narrowing.")
    for row in proofs[-3:]:
        lines.append(f"game.err:{row['line']}: source={row.get('source')} "
                     f"compiler_unresolved={row.get('compiler_unresolved')} "
                     + " ".join(f"{key}={row.get(key, 'unknown')}" for key in (
                         "candidates", "checked", "covered", "missing_inputs",
                         "pointer_changed", "unbounded_offset", "outside_allocation"))
                     + "; sampled operation/candidates, not executed stores")
    admissions = sorted(data["admissions"].values(),
                        key=lambda row: int(row.get("written_bytes", 0)), reverse=True)
    for row in admissions[:3]:
        lines.append(f"game.err:{row['line']}: source={row.get('source')} "
                     + " ".join(f"{key}={row.get(key, 'unknown')}" for key in (
                         "global_access", "unresolved_access", "bound_ranges",
                         "bound_bytes", "written_ranges", "written_bytes"))
                     + "; declared binding sums may overlap, not bytes transferred")
    lines += replay_lines(out)
    lines += list(data["images"].values())
    lines += logs(out, phase, ("texture residency budget", "native Ampere access",
                               "coherent resource"))[-2:]
    return lines
