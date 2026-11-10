"""A translator identity covers its source, optimiser and published executable."""

import hashlib
from pathlib import Path

from .sources import selected_patches, source_hashes


def identity(shader: Path, executable: Path, optimizer: Path, defined_minmax: bool) -> str:
    digest = hashlib.sha256()
    files = sorted((shader / "tools/translator").glob("*.py"))
    files += [shader / "tools/build_translator.py"]
    files += [shader / "tools/xlate" / name
              for name in ("Program.cs", "totk_xlate.csproj", "global.json")]
    files += selected_patches(shader / "tools/xlate", defined_minmax)
    for path in files:
        digest.update(path.relative_to(shader).as_posix().encode() + b"\0")
        digest.update(hashlib.sha256(path.read_bytes()).digest())
    for name, value in source_hashes(shader / "vendor").items():
        digest.update(name.encode() + b"\0" + bytes.fromhex(value))
    for label, path in ((b"spirv-opt", optimizer), (b"executable", executable)):
        digest.update(label + b"\0" + hashlib.sha256(path.read_bytes()).digest())
    return digest.hexdigest()
