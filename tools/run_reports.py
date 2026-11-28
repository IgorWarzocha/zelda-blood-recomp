"""Owner-specific reports delivered by short-lived hc program terminals."""
import argparse
import datetime
import json
from pathlib import Path
import re
import subprocess
import sys

from diagnostics import collect, scopes
from diagnostics._shared import captures, read_json
from run_evidence import verification


def destination(value):
    role, separator, terminal = value.partition("=")
    if role not in scopes() or not separator or not re.fullmatch(r"[a-zA-Z0-9_/-]+", terminal):
        raise argparse.ArgumentTypeError("expected scope=terminal; scopes: " + ", ".join(scopes()))
    return role, terminal


def report(out, role, phase):
    lines = [f"{role} / {phase}: {out}"]
    manifest = read_json(out / "run.json")
    if manifest:
        lines.append("Revision: " + manifest.get("revision", "unknown"))
    build = read_json(out / "build-result.json")
    if build:
        lines.append(f"Build exit={build['exit_code']} elapsed={build['elapsed_seconds']:.2f}s")
    elif phase == "build":
        lines.append("Build outcome unavailable; do not infer success.")
    result = read_json(out / "result.json")
    if result:
        lines.append("Run: " + result.get("outcome", "unknown"))
    checkpoints = out / "checkpoints.jsonl"
    if checkpoints.exists():
        for event in checkpoints.read_text().splitlines()[-6:]:
            lines.append("Stage: " + event)
    failure = read_json(out / "visual-failure.json")
    if failure:
        lines.append("VISUAL FAILURE: " + json.dumps(failure))
    if phase != "build":
        images = captures(out)
        if images:
            latest = read_json(images[-1])
            lines.append(f"Latest capture: {images[-1].name}, elapsed={latest['elapsed']:.1f}s")
        lines.append("No gameplay/visual acceptance inferred from counters or process exit.")
    count = 0
    try:
        for detail in collect(role, out, phase):
            if count == 16:
                lines.append("Diagnostic output truncated at 16 entries; inspect raw evidence.")
                break
            lines.append(str(detail)[:900])
            count += 1
    except Exception as error:
        lines.append(f"DIAGNOSTIC FAILED: {type(error).__name__}: {error}; raw evidence retained.")
    if count == 0:
        lines.append("No area diagnostics collected; do not infer area success.")
    lines.append(f"Full evidence: {out} (report is selective, not a complete diagnosis)")
    return "\n".join(lines) + "\n"


def publish(out, destinations, phase):
    """Write frame_causal report only when a causal trace exists or delivery is requested."""
    verification(out)
    requested = {role for role, _ in destinations}
    if phase == "exit" and (out / "frame-causal.tsv").is_file() and "frame_causal" in scopes():
        requested.add("frame_causal")
    selected = sorted(requested)
    reports = {}
    for role in selected:
        reports[role] = report(out, role, phase)
        (out / f"report-{phase}-{role}.txt").write_text(reports[role])
    recipients = {}
    for role, terminal in destinations:
        recipients.setdefault(terminal, []).append(role)
    for terminal, roles in recipients.items():
        stamp = datetime.datetime.now(datetime.timezone.utc).strftime("%H%M%S.%f")
        path = out / f"delivery-{phase}-{stamp}-{terminal.replace('/', '_')}.txt"
        path.write_text((out / "verification.txt").read_text() + "\n" +
                        "\n".join(reports[role] for role in roles))
        command = ["hc", "run", "--bg", "--parent", terminal,
                   "--cwd", str(out), "cat", str(path)]
        delivery = subprocess.run(command, capture_output=True, text=True)
        with (out / "report-delivery.jsonl").open("a") as log:
            log.write(json.dumps(dict(scopes=roles, parent=terminal, phase=phase,
                                      exit_code=delivery.returncode, stdout=delivery.stdout,
                                      stderr=delivery.stderr)) + "\n")
        if delivery.returncode:
            print(f"Report delivery failed: {roles} -> {terminal}: {delivery.stderr or delivery.stdout}", file=sys.stderr, flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--scope", choices=scopes(), required=True)
    parser.add_argument("--phase", choices=("build", "checkpoint", "exit"), required=True)
    args = parser.parse_args()
    text = report(args.out, args.scope, args.phase)
    path = args.out / f"report-{args.phase}-{args.scope}.txt"
    path.write_text(text)
    print(text, end="", flush=True)


if __name__ == "__main__":
    main()
