#!/usr/bin/env python3
"""Build the project's NativeAOT shader translator from its pinned source bundle."""

import argparse
import hashlib
import json
import os
import platform
import shutil
import subprocess
from pathlib import Path

from translator.identity import identity
from translator.sources import prepare

SHADER = Path(__file__).resolve().parents[1]


def build(args: argparse.Namespace) -> None:
    if platform.system() != "Linux" or platform.machine() != "x86_64":
        raise RuntimeError("this builder requires native x86-64 Linux")
    output = args.out.resolve()
    if output.is_relative_to(SHADER) or SHADER.is_relative_to(output):
        raise RuntimeError("output must be a dedicated build directory outside shader sources")
    dotnet = shutil.which(args.dotnet)
    optimizer = shutil.which("spirv-opt")
    if not dotnet or not optimizer:
        raise RuntimeError("requires the .NET 10 SDK and spirv-opt on PATH")
    optimizer = Path(optimizer).resolve()
    optimizer_hash = hashlib.sha256(optimizer.read_bytes()).hexdigest()
    output.mkdir(parents=True, exist_ok=True)
    xlate = SHADER / "tools/xlate"
    work = output / "translator-work"
    if work.exists():
        shutil.rmtree(work)
    work.mkdir()
    for name in ("Program.cs", "totk_xlate.csproj", "global.json"):
        shutil.copy2(xlate / name, work / name)
    (work / "SpirvOptBuild.cs").write_text(
        "static class SpirvOptBuild { public const string Hash = "
        + json.dumps(optimizer_hash) + "; }\n", encoding="utf-8",
    )
    env = dict(os.environ)
    env.setdefault("DOTNET_ROOT", str(Path(dotnet).resolve().parent))
    env["DOTNET_CLI_TELEMETRY_OPTOUT"] = "1"
    env["DOTNET_SKIP_FIRST_TIME_EXPERIENCE"] = "1"
    sdk = subprocess.run([dotnet, "--version"], cwd=work, env=env,
                         check=True, capture_output=True, text=True).stdout.strip()
    if not sdk.startswith("10."):
        raise RuntimeError(f"requires .NET SDK 10, found {sdk}")
    source = prepare(SHADER / "vendor", xlate, output, args.defined_float_minmax)
    publish = output / "publish"
    if publish.exists():
        shutil.rmtree(publish)
    subprocess.run([
        dotnet, "publish", str(work / "totk_xlate.csproj"), "-c", "Release", "-r", "linux-x64",
        "-p:PublishAot=true", "-p:InvariantGlobalization=true", f"-p:RyuSrc={source}",
        "-o", str(publish),
    ], cwd=work, env=env, check=True)
    executable = publish / "totk_xlate"
    ident = identity(SHADER, executable, optimizer, args.defined_float_minmax)
    temporary = output / "totk_xlate.tmp"
    shutil.copy2(executable, temporary)
    id_temporary = output / "totk_xlate.id.tmp"
    id_temporary.write_text(ident + "\n", encoding="ascii")
    temporary.replace(output / "totk_xlate")
    id_temporary.replace(output / "totk_xlate.id")
    print(f"built {output / 'totk_xlate'} with identity {ident}")


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", type=Path, default=SHADER.parent / "build/xlate",
                        help="dedicated output directory, default build/xlate")
    parser.add_argument("--dotnet", default="dotnet", help=".NET 10 SDK executable")
    parser.add_argument("--defined-float-minmax", action="store_true",
                        help="apply optional integer NaN and signed-zero selection patch")
    try:
        build(parser.parse_args())
    except (RuntimeError, OSError, subprocess.CalledProcessError) as error:
        parser.exit(1, f"shader translator build failed: {error}\n")


if __name__ == "__main__":
    main()
