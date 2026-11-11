#!/usr/bin/env bash
set -euo pipefail
root="$(dirname "$(dirname "$(dirname "$(realpath "$0")")")")"
if (($# < 1 || $# > 2)); then
  echo "usage: $0 PRIVATE_CAPTURE.adpcm|DIRECTORY [REPEATS=1000]" >&2
  exit 2
fi
cargo build --manifest-path "$root/Cargo.toml" --release --offline --locked -p audio --features adpcm-perf --bin adpcm-perf
exec "$root/target/release/adpcm-perf" "$@"
