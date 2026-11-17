#!/usr/bin/env python3
"""Bound two live-lookahead IDs without inferring their unlogged exact keys."""
import argparse
from collections import deque
import hashlib
import json
from pathlib import Path
import re
import subprocess

LOOKAHEAD = (3073968, 3073969)
REQUIRED = (3073965, 3331902)


def sha(data):
    return hashlib.sha256(data).hexdigest()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--run', type=Path, required=True)
    parser.add_argument('--repo', type=Path, required=True)
    parser.add_argument('--out', type=Path, required=True)
    args = parser.parse_args()
    metadata = (args.run / 'run.json').read_bytes()
    run = json.loads(metadata)
    path = args.run / 'game.err'
    limit = path.stat().st_size
    rows = {job: dict(matches=0, first=[], last=deque(maxlen=2), transitions=[])
            for job in LOOKAHEAD + REQUIRED}
    digest, size, line_number, prefix = hashlib.sha256(), 0, 0, b''
    queued, ready, suspend_rows = set(), set(), []
    with path.open('rb') as handle:
        while size < limit:
            part = handle.readline(min(65536, limit - size))
            if not part:
                break
            digest.update(part)
            size += len(part)
            prefix += part[:max(0, 4096 - len(prefix))]
            if not part.endswith(b'\n'):
                continue
            line_number += 1
            line = prefix.decode(errors='replace').rstrip()
            prefix = b''
            for job in rows:
                if re.search(r'\bid=' + str(job) + r'\b', line):
                    row = dict(line=line_number, text=line)
                    target = rows[job]
                    target['matches'] += 1
                    if len(target['first']) < 2:
                        target['first'].append(row)
                    target['last'].append(row)
                    if 'credit wait' not in line:
                        target['transitions'].append(row)
            match = re.search(r'required native graphics (QUEUED|READY) id=(\d+)', line)
            if match:
                (queued if match[1] == 'QUEUED' else ready).add(int(match[2]))
            if 'native compilation suspended' in line and any(
                    value in line for value in ('submit=131424 command=31113', 'submit=131650 command=20443')):
                suspend_rows.append(dict(line=line_number, text=line))
    assert size == limit
    for row in rows.values():
        row['last'] = list(row['last'])
        assert len(row['transitions']) <= 12
    sources = {}
    for name in ['nvn/src/native/replay/native_shader/pipeline/anticipated.rs',
                 'nvn/src/native/replay/native_shader/pipeline/required.rs',
                 'nvn/src/native/replay/graphics/native/lookahead.rs',
                 'vk/src/gpu/game/native/preparation/compilation.rs',
                 'platform/src/memory/admission.rs']:
        data = subprocess.check_output(['git', 'show', run['revision'] + ':' + name], cwd=args.repo)
        sources[name] = sha(data)
    result_path = args.run / 'result.json'
    final_result = None
    if result_path.exists():
        result_bytes = result_path.read_bytes()
        final_result = dict(sha256=sha(result_bytes), result=json.loads(result_bytes))
    report = dict(schema=1, run=str(args.run), revision=run['revision'], run_result=final_result,
        run_json_sha256=sha(metadata), host=run['executable'],
        log_prefix=dict(bytes=size, logical_lines=line_number, sha256=digest.hexdigest(),
                        ends_with_newline=not prefix, matches_file_size_at_end=path.stat().st_size == size),
        jobs=rows, source_sha256=sources,
        required_progress=dict(queued=len(queued), ready=len(ready),
                               queued_without_ready=sorted(queued - ready)),
        selected_consumers=suspend_rows,
        conclusions=[
            '3073968 and 3073969 have explicit optional live-lookahead origins.',
            'require_anticipated can silently claim an exact future consumer and promote priority.',
            'CompilationWait.ordered describes admission order, not the required priority flag.',
            'Queue/wait records alone do not establish whether either lookahead was later claimed.',
            'No exact stage, source, recipe or native key is logged for these lookahead IDs; word counts do not supply that identity.',
            'Queue construction requires checked CPU stage products and an exact native key absent from the current owner cache.',
            'The selected required graphics jobs separately returned and reached owner-installed READY.',
            'No attribution of the white world, current frame blockage or GPU execution is made.'])
    args.out.write_text(json.dumps(report, indent=2, sort_keys=True) + '\n')
    print(json.dumps(dict(out=str(args.out), sha256=sha(args.out.read_bytes()),
                         log_prefix=report['log_prefix'], required_progress=report['required_progress'])))


if __name__ == '__main__':
    main()
