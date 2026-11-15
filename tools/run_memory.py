"""Bounded memory evidence sampled by the supervisor outside the run slice."""
import datetime
import json
import os
from pathlib import Path, PurePosixPath
import sys
import tempfile
import time


HANDOFF_ENV = "_ZELDA_RUN_MEMORY_HANDOFF"
CGROUP_ROOT = Path("/sys/fs/cgroup")
INTERVAL = 1.0
LIMITS = ("memory.high", "memory.max", "memory.swap.high", "memory.swap.max")
VALUES = ("memory.current", "memory.peak", "memory.swap.current", "memory.swap.peak", *LIMITS)
COUNTERS = ("memory.events", "memory.events.local", "memory.swap.events", "cgroup.events")
STAT_FIELDS = ("anon", "file", "kernel", "kernel_stack", "pagetables", "sec_pagetables",
               "percpu", "sock", "shmem", "file_mapped", "file_dirty", "file_writeback",
               "inactive_anon", "active_anon", "inactive_file", "active_file", "unevictable",
               "slab_reclaimable", "slab_unreclaimable")


def read_text(path):
    with path.open(encoding="utf-8") as source:
        text = source.read(65537)
    if len(text) > 65536:
        raise ValueError(f"{path}: evidence input exceeds 64 KiB")
    return text


def write_json(path, value):
    pending = path.with_name(path.name + ".pending")
    pending.write_text(json.dumps(value, indent=2) + "\n", encoding="utf-8")
    pending.replace(path)


def number(text):
    value = int(text)
    if value < 0:
        raise ValueError("negative kernel memory counter")
    return value


def table(text):
    fields = {}
    for line in text.splitlines():
        key, value = line.split()
        if key in fields:
            raise ValueError(f"duplicate kernel memory field {key}")
        fields[key] = number(value)
    return fields


def values(directory, names):
    result, errors = {}, {}
    for name in names:
        try:
            text = read_text(directory / name).strip()
            result[name] = text if text == "max" else number(text)
        except (OSError, ValueError) as error:
            errors[name] = str(error)
    return result, errors


def group_snapshot(directory):
    scalar, errors = values(directory, VALUES)
    counters = {}
    for name in (*COUNTERS, "memory.stat"):
        try:
            counters[name] = table(read_text(directory / name))
        except (OSError, ValueError) as error:
            errors[name] = str(error)
    stats = counters.pop("memory.stat", {})
    cpu = {}
    for name in ("cpu.max", "cpu.stat"):
        try:
            text = read_text(directory / name).strip()
            cpu[name] = table(text) if name == "cpu.stat" else text
        except (OSError, ValueError) as error:
            errors[name] = str(error)
    return dict(path="/" + str(directory.relative_to(CGROUP_ROOT)).removeprefix("."),
                values=scalar, counters=counters, cpu=cpu,
                stat_bytes={key: stats[key] for key in STAT_FIELDS if key in stats},
                errors=errors)


def host_memory():
    result, errors = {}, {}
    try:
        wanted = {"MemTotal", "MemAvailable", "SwapTotal", "SwapFree"}
        for line in read_text(Path("/proc/meminfo")).splitlines():
            key, raw = line.split(":", 1)
            if key in wanted:
                value, unit = raw.split()
                if unit != "kB":
                    raise ValueError(f"unsupported /proc/meminfo unit {unit}")
                result[key] = number(value) * 1024
        for key in wanted - result.keys():
            errors[key] = "missing from /proc/meminfo"
    except (OSError, ValueError) as error:
        errors["/proc/meminfo"] = str(error)
    return dict(meminfo_bytes=result, errors=errors)


def cgroup_directory(group):
    path = PurePosixPath(group)
    if not path.is_absolute() or ".." in path.parts:
        raise ValueError("invalid absolute cgroup path")
    return CGROUP_ROOT.joinpath(*path.parts[1:])


def snapshot(group):
    """Read kernel files only. Missing counters remain unknown, never zero."""
    directory = cgroup_directory(group)
    ancestors = []
    parent = directory.parent
    checked = 0
    while directory != CGROUP_ROOT and parent != CGROUP_ROOT and checked < 32:
        limits, errors = values(parent, LIMITS)
        try:
            cpu_limited = read_text(parent / "cpu.max").split()[0] != "max"
        except (OSError, ValueError, IndexError):
            cpu_limited = True  # Preserve an unreadable ancestor as evidence.
        if errors or cpu_limited or any(type(value) is int for value in limits.values()):
            ancestors.append(group_snapshot(parent))
        parent = parent.parent
        checked += 1
    return dict(schema=1, captured_at=datetime.datetime.now(datetime.timezone.utc).isoformat(),
                cgroup=group_snapshot(directory), finite_or_unreadable_ancestors=ancestors,
                ancestors_truncated=checked == 32 and parent != CGROUP_ROOT,
                host=host_memory(),
                meaning="Values/stat are bytes; counters are counts. Stat categories overlap. "
                        "Ancestor counters include other workloads; compare with the first sample.")


def register(out, name):
    """Publish the child's exact artifact directory; never infer the latest run."""
    try:
        marker = os.environ.pop(HANDOFF_ENV, None)
        if not marker:
            raise ValueError("outer memory supervisor handoff is unavailable")
        group = next(line.split(":", 2)[2] for line in
                     read_text(Path("/proc/self/cgroup")).splitlines() if line.startswith("0::"))
        parts = PurePosixPath(group).parts
        group = PurePosixPath(*parts[:parts.index(name) + 1]).as_posix()
        cgroup_directory(group)
        write_json(Path(marker), dict(slice=name, output=str(out.resolve()), cgroup=group))
    except (OSError, ValueError, StopIteration) as error:
        print(f"Memory evidence registration: {error}", file=sys.stderr, flush=True)
        try:
            write_json(out / "cgroup-memory-registration-error.json", dict(error=str(error)))
        except OSError as failed:
            print(f"Memory evidence error artifact: {failed}", file=sys.stderr, flush=True)


class Evidence:
    """One-second polling in the existing outer supervisor, with fixed file count."""
    def __init__(self, name):
        self.name = name
        self.started = time.monotonic()
        self.temporary = None
        self.marker = None
        self.out = None
        self.group = None
        self.samples = 0
        self.peak = -1
        self.errors = {}
        try:
            self.temporary = tempfile.TemporaryDirectory(prefix="zelda-run-memory-")
            self.marker = Path(self.temporary.name) / "run.json"
        except OSError as error:
            self.warn("handoff", error)

    def environment(self):
        return {HANDOFF_ENV: str(self.marker)} if self.marker else {}

    def warn(self, key, error):
        if key not in self.errors:
            print(f"Memory evidence {key}: {error}", file=sys.stderr, flush=True)
        self.errors[key] = dict(error=str(error), occurrences=self.errors.get(key, {}).get("occurrences", 0) + 1)

    def bind(self):
        if self.out is not None:
            return True
        if self.marker is None:
            return False
        try:
            value = json.loads(read_text(self.marker))
            out = Path(value["output"])
            group = value["cgroup"]
            if (value["slice"] != self.name or not out.is_absolute() or not out.is_dir()
                    or cgroup_directory(group).name != self.name):
                raise ValueError("run memory handoff does not match the owned slice/output")
            self.out, self.group = out, group
            return True
        except FileNotFoundError:
            return False
        except (OSError, ValueError, KeyError, TypeError) as error:
            self.warn("registration", error)
            return False

    def save(self, label, value):
        try:
            write_json(self.out / f"cgroup-memory-{label}.json", dict(value, sample_kind=label))
        except OSError as error:
            self.warn("write-" + label, error)

    def capture(self):
        return dict(snapshot(self.group), slice=self.name, supervisor_pid=os.getpid(),
                    elapsed_seconds=time.monotonic() - self.started,
                    sample_interval_seconds=INTERVAL,
                    scope="aggregate run slice: build, preparation, transport and game")

    def sample(self):
        if not self.bind():
            return
        value = self.capture()
        current = value["cgroup"]["values"].get("memory.current")
        if type(current) is not int:
            # Preserve the last readable live sample if the kernel removed a group.
            self.save("unavailable", value)
            return
        if self.samples == 0:
            self.save("first", value)
        self.samples += 1
        self.save("live", dict(value, live_samples=self.samples))
        if current > self.peak:
            self.peak = current
            self.save("sampled-peak", dict(value,
                      peak_meaning="highest sampled memory.current, not the exact kernel memory.peak composition"))

    def finish(self, returncode):
        # The caller invokes this before stop/revert can remove the run slice.
        if self.bind():
            self.save("exit", dict(self.capture(), launcher_returncode=returncode,
                      launcher_exited=returncode is not None, live_samples=self.samples,
                      sampled_peak_current_bytes=self.peak if self.peak >= 0 else None,
                      collection_errors=self.errors,
                      exit_meaning="before slice cleanup; remaining children may still hold memory. "
                                   "Post-exit current/stat are not peak attribution; see live and sampled-peak"))
        else:
            self.warn("final", "no exact artifact directory registered; no run path guessed")
        if self.temporary is not None:
            try:
                self.temporary.cleanup()
            except OSError as error:
                self.warn("handoff-cleanup", error)
