"""One physically bounded exact compiler job inside the existing owned group."""
import os
from pathlib import Path
import resource
import subprocess
import sys
import tempfile


MIB = 1024 * 1024


def available_bytes():
    values = dict(line.split(":", 1) for line in Path("/proc/meminfo").read_text().splitlines())
    available = int(values["MemAvailable"].split()[0]) * 1024
    group = next(line[3:] for line in Path("/proc/self/cgroup").read_text().splitlines()
                 if line.startswith("0::"))
    base = Path("/sys/fs/cgroup")
    current = base / group.lstrip("/")
    if not current.is_relative_to(base) or ".." in current.parts:
        raise ValueError("invalid compiler cgroup")
    while True:
        for name in ("memory.max", "memory.high"):
            try:
                limit = (current / name).read_text().strip()
            except FileNotFoundError:
                # The root cgroup has no memory limit, and controllers can be
                # absent below a non-delegating ancestor. Still walk upward.
                continue
            if limit != "max":
                used = int((current / "memory.current").read_text())
                available = min(available, max(0, int(limit) - used))
        if current == base:
            break
        current = current.parent
    return max(0, available - 2048 * MIB)


def run():
    executable, root, token, code_bytes, optimize, *target = sys.argv[1:]
    if len(target) != 5:
        raise ValueError("invalid cold target arguments")
    estimate = max(2048 * MIB, 512 * MIB + int(code_bytes) * 131072)
    previous = 0
    for attempt in range(2):
        if Path(executable).with_name(token + ".cancelled").exists():
            raise RuntimeError("native server cold job cancelled")
        credits = min(estimate * (1 if attempt == 0 else 4), available_bytes())
        if credits < 256 * MIB or (attempt and credits <= previous):
            raise RuntimeError("native server cold job lacks physical memory headroom")
        budget = credits - min(credits // 8, 256 * MIB)

        def limits():
            resource.setrlimit(resource.RLIMIT_CORE, (0, 0))
            resource.setrlimit(resource.RLIMIT_AS, (budget, budget))

        env = dict(os.environ, ZELDA_NATIVE_COMPILER_BUDGET=str(budget),
                   ZELDA_NATIVE_SPIRV_OPTIMIZE=optimize)
        env.pop("ZELDA_NATIVE_PREP_STREAM", None)
        print(f"native.server_cold token={token} attempt={attempt} credits={credits} address_limit={budget}",
              file=sys.stderr, flush=True)
        with tempfile.TemporaryFile() as output, tempfile.TemporaryFile() as errors:
            child = subprocess.run([executable, "--native-preparation-job", root,
                                    "exact-record", token, *target, "-"],
                                   stdin=subprocess.DEVNULL, stdout=output, stderr=errors,
                                   env=env, preexec_fn=limits)
            output.seek(0)
            reply = output.read(65537)
            errors.seek(0)
            detail = errors.read(65536)
        sys.stderr.buffer.write(detail)
        sys.stderr.flush()
        print(f"native.server_cold token={token} attempt={attempt} status={child.returncode}",
              file=sys.stderr, flush=True)
        if len(reply) > 65536:
            raise ValueError("oversize cold worker reply")
        if child.returncode == 0:
            sys.stdout.buffer.write(reply)
            return 0
        diagnostic = detail + reply
        if reply.startswith(b"failed\t"):
            try:
                diagnostic += bytes.fromhex(reply.split(b"\t", 1)[1].decode().strip())
            except (ValueError, UnicodeError):
                pass
        allocator = child.returncode in (-6, -9) or any(
            text in diagnostic for text in
            (b"bad_alloc", b"Cannot allocate memory", b"memory allocation", b"out of memory"))
        if attempt == 0 and allocator:
            previous = credits
            continue
        raise RuntimeError(f"native cold worker exited {child.returncode}: " +
                           (reply + detail).decode("utf-8", errors="replace")[-8192:])
    raise RuntimeError("native cold worker retry exhausted")


if __name__ == "__main__":
    try:
        sys.exit(run())
    except (OSError, ValueError, RuntimeError) as error:
        print("failed\t" + str(error).encode().hex(), flush=True)
        sys.exit(1)
