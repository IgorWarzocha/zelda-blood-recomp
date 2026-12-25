"""Build the actual host and retain CPU use and affinity from Cargo startup."""
from collections import Counter
import hashlib
import json
import os
import shutil
from pathlib import Path
import subprocess
import time
import tomllib

from run_memory import cgroup_directory, table


REQUIRED_RUST = "1.100.1"


def configured_rustc(env):
    """Preserve Cargo's explicit compiler selection before pinning its executable."""
    compiler = None
    root = Path.cwd()
    directories = [p / ".cargo" for p in (root, *root.parents)]
    directories.append(Path(env.get("CARGO_HOME", Path.home() / ".cargo")))
    for directory in dict.fromkeys(directories):
        path = next((directory / name for name in ("config", "config.toml")
                     if (directory / name).is_file()), None)
        if path is None:
            continue
        config = tomllib.loads(path.read_text())
        if config.get("include"):
            raise ValueError(f"cannot attest toolchain selection through Cargo include in {path}")
        configured_env = config.get("env", {})
        if any(name in configured_env for name in
               ("RUSTC", "CARGO_BUILD_RUSTC", "RUSTUP_TOOLCHAIN", "PATH")):
            raise ValueError(f"move compiler environment selection from {path} to the runner environment")
        value = config.get("build", {}).get("rustc")
        if compiler is None and value is not None:
            compiler = (str(directory.parent / value)
                        if os.sep in value and not Path(value).is_absolute() else value)
    return next((env[name] for name in ("RUSTC", "CARGO_BUILD_RUSTC") if name in env), compiler)


def rust_tool(command, name, env):
    executable = shutil.which(command, path=env.get("PATH"))
    if executable is None:
        raise ValueError(f"{name} executable not found: {command}")
    executable = str(Path(executable).absolute())
    resolved = Path(executable).resolve()
    if resolved.name == "rustup":
        # `which` resolves the current override to installed storage; no toolchain
        # installation, global default or directory override is changed here.
        result = subprocess.run([str(resolved), "which", name], env=env,
                                text=True, capture_output=True, timeout=15)
        if result.returncode:
            raise ValueError(f"installed {name} selection failed: {result.stderr.strip()}")
        executable = result.stdout.strip()
    result = subprocess.run([executable, "--version", "--verbose"], env=env,
                            text=True, capture_output=True, timeout=15)
    release = next((line.split(":", 1)[1].strip() for line in result.stdout.splitlines()
                    if line.startswith("release:")), None)
    if result.returncode or release != REQUIRED_RUST:
        observed = result.stdout.splitlines()[:1] or [result.stderr.strip()]
        raise ValueError(f"{name} must be {REQUIRED_RUST}: {executable}: {' '.join(observed)}")
    return dict(executable=executable, resolved=str(Path(executable).resolve()),
                release=release, verbose_version=result.stdout.strip())


def toolchain(env):
    compiler = configured_rustc(env)
    user_bin = Path(env.get("CARGO_HOME", Path.home() / ".cargo")) / "bin"
    cargo = env.get("CARGO")
    if cargo is None:
        cargo = str(user_bin / "cargo") if (user_bin / "cargo").is_file() else "cargo"
    cargo = rust_tool(cargo, "cargo", env)
    if compiler is None:
        sibling = Path(cargo["executable"]).parent / "rustc"
        compiler = str(sibling) if sibling.is_file() else "rustc"
    rustc = rust_tool(compiler, "rustc", env)
    receipt = dict(required_release=REQUIRED_RUST, cargo=cargo, rustc=rustc,
                   rustup_toolchain=env.get("RUSTUP_TOOLCHAIN"))
    # Cargo and build scripts receive the exact compiler whose version was checked.
    # Compiler wrappers and every unrelated caller/build setting remain untouched.
    return env | {"RUSTC": rustc["executable"]}, receipt


def source_identity():
    revision = subprocess.check_output(["git", "rev-parse", "HEAD"], text=True).strip()
    changes = subprocess.check_output(["git", "diff", "--no-ext-diff", "--binary", revision])
    untracked = subprocess.check_output(["git", "ls-files", "--others", "--exclude-standard", "-z"])
    return dict(revision=revision, tracked_dirty=bool(changes),
                tracked_diff_sha256=hashlib.sha256(changes).hexdigest(),
                untracked_content_unattested=bool(untracked))


def attest_binary(out, sha256):
    path = out / "build-result.json"
    result = json.loads(path.read_text())
    result["executable_sha256"] = sha256
    path.write_text(json.dumps(result, indent=2) + "\n")


def sample(group, started):
    masks = Counter()
    processes = Counter()
    for pid in (group / "cgroup.procs").read_text().split():
        proc = Path("/proc") / pid
        try:
            name = (proc / "comm").read_text().strip()
            if name == "rustc":
                args = (proc / "cmdline").read_bytes().split(b"\0")
                if b"--crate-name" in args:
                    name += ":" + os.fsdecode(args[args.index(b"--crate-name") + 1])
            processes[name] += 1
            for thread in (proc / "task").iterdir():
                try:
                    mask = tuple(sorted(os.sched_getaffinity(int(thread.name))))
                    masks[mask] += 1
                except ProcessLookupError:
                    pass
        except (FileNotFoundError, ProcessLookupError):
            pass
    return dict(elapsed_s=time.monotonic() - started, processes=processes,
                thread_affinities=[dict(cpus=mask, threads=n) for mask, n in masks.items()],
                cpu=table((group / "cpu.stat").read_text()))


def build(out, env, jobs):
    source = source_identity()
    env = env | {"CARGO_PROFILE_RELEASE_DEBUG": "2"}
    for name in ("C_INCLUDE_PATH", "CPLUS_INCLUDE_PATH"):
        env.pop(name, None)
    try:
        env, selected = toolchain(env)
    except (OSError, ValueError, subprocess.SubprocessError) as error:
        message = f"Rust toolchain preflight failed: {error}"
        print(message, flush=True)
        (out / "build.log").write_text(message + "\n")
        (out / "build-result.json").write_text(json.dumps(dict(
            exit_code=2, jobs=jobs, elapsed_seconds=0,
            source_at_start=source, tracked_source_unchanged=source == source_identity(),
            toolchain_error=str(error))) + "\n")
        return 2
    print("Rust build toolchain: " + json.dumps(selected), flush=True)
    argv = [selected["cargo"]["executable"], "build", "--jobs", str(jobs),
            "--timings", "--release", "--offline", "--locked", "-p", "host", "--bin", "host"]
    group = cgroup_directory(next(line[3:] for line in Path("/proc/self/cgroup").read_text().splitlines()
                                  if line.startswith("0::")))
    print(f"Rust host build: {jobs} Cargo jobs; CPU samples: {out / 'build-cpu.jsonl'}", flush=True)
    started = time.monotonic()
    with (out / "build.log").open("x") as log, (out / "build-cpu.jsonl").open("x") as samples:
        print("Rust build toolchain: " + json.dumps(selected), file=log, flush=True)
        def record():
            try:
                row = sample(group, started)
            except (OSError, ValueError) as error:
                row = dict(elapsed_s=time.monotonic() - started, unavailable=str(error))
            print(json.dumps(row), file=samples, flush=True)
        record()
        with subprocess.Popen(argv, env=env, stdout=log, stderr=subprocess.STDOUT) as cargo:
            while True:
                try:
                    cargo.wait(timeout=1)
                except subprocess.TimeoutExpired:
                    record()
                else:
                    break
        record()
    (out / "build-result.json").write_text(json.dumps(dict(
        exit_code=cargo.returncode, jobs=jobs, elapsed_seconds=time.monotonic() - started,
        source_at_start=source, tracked_source_unchanged=source == source_identity(),
        toolchain=selected)) + "\n")
    return cargo.returncode


def blood_compiler():
    return shutil.which("blood") or str(Path.home() / ".blood/bin/blood")


def build_blood(out, env, executable):
    """Build the Blood host, with the symbols CPU samples need."""
    source = source_identity()
    executable.parent.mkdir(parents=True, exist_ok=True)
    started = time.monotonic()
    with (out / "build.log").open("x") as log:
        code = subprocess.run([blood_compiler(), "build", "host.main", "--symbols", "-o", str(executable)],
                              cwd="blood", env=env, stdout=log, stderr=subprocess.STDOUT).returncode
    version = subprocess.run([blood_compiler(), "--version"], capture_output=True, text=True).stdout.strip()
    (out / "build-result.json").write_text(json.dumps(dict(
        exit_code=code, elapsed_seconds=time.monotonic() - started, source_at_start=source,
        tracked_source_unchanged=source == source_identity(), toolchain=dict(blood=version))) + "\n")
    return code
