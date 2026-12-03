"""Qualify native guest shader warmth from the game process, not a cache path."""
import json
from pathlib import Path
import re


_COMPILER = re.compile(r"^nvn: (?:guest startup|pipeline preparation finished) native=true compiler=([0-9a-f]{64});")
_GUARD = re.compile(r"^replay\.cache_only active scope=native_guest compiler=([0-9a-f]{64})$")
_DRIVER = re.compile(r"^vk\.pipeline_cache seed=deferred path=(.*); driver cache created only")
_STAGE_COMPILES = re.compile(r"\bstage_compiles=(\d+)")


def _evidence(run):
    compiler, driver, guarded = set(), set(), set()
    violations = []
    total = 0
    with (run / "game.err").open(encoding="utf-8", errors="replace") as stderr:
        for line in stderr:
            if match := _COMPILER.match(line):
                compiler.add(match[1])
            if match := _GUARD.match(line):
                guarded.add(match[1])
            if match := _DRIVER.match(line):
                name = Path(match[1]).name
                driver.add(name.removesuffix(".utility.bin") + ".bin"
                           if name.endswith(".utility.bin") else name)
            stages = _STAGE_COMPILES.search(line) if line.startswith("nvn.gpl_stats ") else None
            if (line.startswith(("replay.cache_only miss ", "replay.cache_only unavailable ",
                                 "native.artifact_compile begin "))
                or "native compiler: direct_emitted=" in line
                or "compiler.driver admitted" in line
                or (stages and int(stages[1]) > 0)):
                total += 1
                if len(violations) < 8:
                    violations.append(line.rstrip())
    return dict(compiler=sorted(compiler), driver=sorted(driver), guarded=sorted(guarded),
                violations=violations, violation_count=total)


def warm_requirements(source_run, expected_compiler=None):
    """Bind the source guest and driver, plus the selected compiler namespace."""
    source_run = Path(source_run).resolve(strict=True)
    source = json.loads((source_run / "run.json").read_text())
    e = _evidence(source_run)
    if len(e["compiler"]) != 1 or len(e["driver"]) != 1 or not e["driver"][0].endswith(".bin"):
        raise ValueError("source lacks one native compiler and Vulkan cache identity")
    if expected_compiler is not None and not re.fullmatch(r"[0-9a-f]{64}", expected_compiler):
        raise ValueError("expected compiler ID must be 64 lowercase hex digits")
    return dict(source_run=str(source_run), source_compiler=e["compiler"][0],
                compiler=expected_compiler or e["compiler"][0], driver=e["driver"][0],
                display=source["display"], guest_sha256=source["native_code"]["sha256"],
                historical_guarded=e["guarded"] == e["compiler"] and e["violation_count"] == 0)


def check_run(candidate_run, warm, *, cache_only=True):
    """Check the actual artifact and renderer after owned shutdown."""
    candidate_run = Path(candidate_run)
    candidate = json.loads((candidate_run / "run.json").read_text())
    e = _evidence(candidate_run)
    problems = []
    if e["compiler"] != [warm["compiler"]]:
        problems.append("live host did not use the expected compiler")
    guard_requested = candidate.get("flags", {}).get("ZELDA_REPLAY_CACHE_ONLY") == "1"
    if cache_only:
        if not guard_requested or e["guarded"] != [warm["compiler"]]:
            problems.append("live host did not activate the cache-only guard")
    elif guard_requested or e["guarded"]:
        problems.append("diagnostic permits live compilation, but cache-only was active")
    if e["driver"] != [warm["driver"]]:
        problems.append("live host used a different Vulkan device/driver cache identity")
    if candidate["native_code"]["sha256"] != warm["guest_sha256"]:
        problems.append("candidate used a different native guest binary")
    if cache_only and e["violation_count"]:
        problems.append("cache-only miss or live compilation observed")
    return dict(qualified=cache_only and not problems, identity_qualified=not problems,
                scope="native_guest", policy="cache-only" if cache_only else "live-compilation-diagnostic",
                problems=problems, evidence=e,
                display=dict(source=warm["display"], candidate=candidate["display"],
                             same=warm["display"] == candidate["display"]), requirements=warm)
