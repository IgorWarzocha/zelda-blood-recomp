"""One physically bounded exact compiler job inside the existing owned group."""
import os
from pathlib import Path
import resource
import subprocess
import sys
import tempfile
import time

from server_cold_budget import MIB, reservation


def run():
    executable, root, token, code_bytes, optimize, *target = sys.argv[1:]
    if len(target) != 5:
        raise ValueError("invalid cold target arguments")
    estimate = max(2048 * MIB, 512 * MIB + int(code_bytes) * 131072)
    previous = 0
    for attempt in range(2):
        if Path(executable).with_name(token + ".cancelled").exists():
            raise RuntimeError("native server cold job cancelled")
        admission_at = time.monotonic()
        with reservation(Path(executable).parent, token,
                         estimate * (1 if attempt == 0 else 4), previous) as credits:
            budget = credits - min(credits // 8, 256 * MIB)

            def limits():
                resource.setrlimit(resource.RLIMIT_CORE, (0, 0))
                resource.setrlimit(resource.RLIMIT_AS, (budget, budget))

            env = dict(os.environ, ZELDA_NATIVE_COMPILER_BUDGET=str(budget),
                       ZELDA_NATIVE_SPIRV_OPTIMIZE=optimize)
            env.pop("ZELDA_NATIVE_PREP_STREAM", None)
            wait_ms = (time.monotonic() - admission_at) * 1000
            print(f"native.server_cold token={token} attempt={attempt} credits={credits} address_limit={budget} admission_ms={wait_ms:.3f}",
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
