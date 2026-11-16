"""Bounded executed-fault headers, separate from pending-source context payloads."""
import re


CHUNK_BYTES = 8192
OVERLAP_BYTES = 512  # Longer than either complete, fixed-width header grammar.
MAX_HEADERS = 64
MAX_INSTALLATION_SOURCES = 1024
FAULT = re.compile(
    rb"executed native Ampere access has no coherent resource: "
    rb"stage=(Vertex|TessControl|TessEval|Geometry|Fragment|Compute|Task|Mesh) "
    rb"source=([0-9a-f]{64}) misses=([0-9]{1,10}) "
    rb"first_address=(0x[0-9a-f]{1,16}) native_site=\+(0x[0-9a-f]{1,8}) "
    rb"access=(0x[0-9a-f]{1,8}) bytes=([0-9]{1,10})(?= )"
)
INSTALLATION = re.compile(
    rb"nvn: prepared native compute installed program=(0x[0-9a-f]{1,16}) "
    rb"source=([0-9a-f]{64}) fingerprint=([0-9a-f]{64})(?=;)"
)


class NativeFaultHeaders:
    """Feed raw readline chunks in order; retain no full line or fault payload."""

    def __init__(self):
        self.offset = self.line_start = self.line = self.seen_end = 0
        self.tail = b""
        self.headers = []
        self.header_count = self.outside_prefix_count = 0
        self.installations = {}
        self.installation_count = self.omitted_installations = 0

    def feed(self, raw, line):
        if len(raw) > CHUNK_BYTES:
            raise ValueError("native fault scanner requires bounded log chunks")
        if line != self.line:
            self.tail = b""
            self.line, self.line_start = line, self.offset
        data = self.tail + raw
        base = self.offset - len(self.tail)
        matches = [(match.start(), kind, match) for kind, pattern in
                   (("fault", FAULT), ("installation", INSTALLATION))
                   for match in pattern.finditer(data)]
        for _, kind, match in sorted(matches):
            start, end = base + match.start(), base + match.end()
            if start < self.seen_end:
                continue
            self.seen_end = end
            location = dict(line=line, byte_offset=start,
                            line_byte_offset=start - self.line_start)
            values = [part.decode("ascii") for part in match.groups()]
            if kind == "installation":
                program, source, fingerprint = values
                key = ("Compute", source)
                self.installation_count += 1
                if key not in self.installations and len(self.installations) >= MAX_INSTALLATION_SOURCES:
                    self.omitted_installations += 1
                    continue
                self.installations[key] = dict(**location, stage="Compute", source=source,
                                               program=program, fingerprint=fingerprint,
                                               relationship="same_source_and_stage_only")
                continue
            stage, source, misses, address, site, access, width = values
            self.header_count += 1
            self.outside_prefix_count += end - self.line_start > CHUNK_BYTES
            if len(self.headers) < MAX_HEADERS:
                self.headers.append(dict(
                    **location, stage=stage, source=source, misses=int(misses),
                    first_address=int(address, 16), native_site=int(site, 16),
                    access=int(access, 16), bytes=int(width),
                    same_source_stage_installation=self.installations.get((stage, source))))
        self.offset += len(raw)
        self.tail = b"" if raw.endswith(b"\n") else data[-OVERLAP_BYTES:]

    def report(self):
        return dict(schema_version=1, header_count=self.header_count,
                    headers_outside_line_prefix=self.outside_prefix_count,
                    omitted_headers=self.header_count - len(self.headers),
                    installation_receipts_seen=self.installation_count,
                    omitted_installation_receipts=self.omitted_installations,
                    headers=self.headers,
                    limits=dict(chunk_bytes=CHUNK_BYTES, overlap_bytes=OVERLAP_BYTES,
                                retained_headers=MAX_HEADERS,
                                retained_installation_sources=MAX_INSTALLATION_SOURCES),
                    boundary="Executed fault headers only; same-source/stage installation "
                             "does not join an exact specialization or establish executable readiness.")


def print_faults(report):
    print("\nExecuted native coherence faults:")
    if report["header_count"] == 0:
        print("  No executed coherence-fault header observed; absence is not area acceptance.")
    for row in report["headers"]:
        print(f"  game.err:{row['line']} byte={row['byte_offset']} "
              f"line_byte={row['line_byte_offset']} stage={row['stage']} source={row['source']} "
              f"misses={row['misses']} first_address={row['first_address']:#x} "
              f"native_site=+{row['native_site']:#x} access={row['access']:#x} bytes={row['bytes']}")
        installed = row["same_source_stage_installation"]
        if installed:
            print(f"    same-source/stage installation game.err:{installed['line']} "
                  f"program={installed['program']} fingerprint={installed['fingerprint']}; "
                  "no exact specialization or executable-readiness join")
    if report["omitted_headers"]:
        print(f"  Further headers omitted by report limit: {report['omitted_headers']}")
