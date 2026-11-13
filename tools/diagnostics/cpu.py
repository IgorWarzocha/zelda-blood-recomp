"""CPU/recompiler owner: guest execution and native code generation."""
from ._shared import logs
from ._workload import workload


def collect(out, phase):
    if phase == "build":
        return logs(out, phase, ("cpu/", "compiled-guest/", "host/"))
    data = workload(out)
    lines = []
    total = data["cpu_total"]
    if total:
        lines.append(f"game.err:{total['line']}: CPU cost capture elapsed_ms={total.get('elapsed_ms')} "
                     f"final={total.get('final')} native_threads={total.get('observed_native_threads')} "
                     f"thread_cpu_s={int(total.get('thread_cpu_ns', 0)) / 1e9:.3f}; "
                     "sampled native-thread coverage only, excludes replay/completion workers")
    else:
        lines.append("CPU cost capture absent; native CPU saturation/wait attribution unknown.")
    for kind, row in data["cpu"].items():
        count = int(row["completed"])
        mean_us = int(row["cpu_ns"]) / max(count, 1) / 1000
        lines.append(f"game.err:{row['line']}: kind={kind} samples={count} cpu_mean_us={mean_us:.3f} "
                     f"wall_s={int(row['wall_ns']) / 1e9:.3f} "
                     f"condvar_s={int(row.get('condvar_ns', 0)) / 1e9:.3f}; "
                     "sampled callbacks, nested/wait-inclusive; not frame critical-path time")
    return lines + logs(out, phase, ("guest exception", "panicked at", "received signal"))[-3:]
