#!/usr/bin/env python3
"""Summarise actual driver cohorts and blocked credits from one retained run."""
import argparse
import collections
import hashlib
import json
from pathlib import Path
import re


def number(line, name):
    match = re.search(rf"\b{re.escape(name)}=(\d+)", line)
    return int(match[1]) if match else None


def summarise(run):
    raw = (run / 'game.err').read_bytes()
    manifest = json.loads((run / 'run.json').read_text())
    result = json.loads((run / 'result.json').read_text())
    cohorts, members, waits = [], [], {}
    for lineno, line in enumerate(raw.decode(errors='replace').splitlines(), 1):
        if line.startswith('compiler.driver admitted '):
            members.append(dict(line=lineno, class_id=number(line, 'class'),
                                credits=number(line, 'whole_call_credits')))
        elif line.startswith('compiler.driver cohort complete '):
            cohorts.append(dict(
                line=lineno,
                growth_bytes=number(line, 'observed_charge_growth'),
                admissions=len(members),
                classes=dict(collections.Counter(str(m['class_id']) for m in members)),
                first_admission_line=members[0]['line'] if members else None,
                last_admission_line=members[-1]['line'] if members else None,
                completion_record=line))
            members = []
        elif line.startswith('vk: native driver credit wait '):
            match = re.search(r'requested_bytes: (\d+).*reserved_bytes: (\d+), active: (\d+)', line)
            available = re.search(r'available_bytes: (\d+)', line)
            if match and available and match[2] == match[3] == '0':
                waits[number(line, 'id')] = dict(
                    id=number(line, 'id'), words=number(line, 'words'), line=lineno,
                    requested_bytes=int(match[1]), available_bytes=int(available[1]),
                    reserved_bytes=0, active=0,
                    allocation_limited='allocation_limited: true' in line)
    mixed = [c for c in cohorts if len(c['classes']) > 1]
    dominant = max(mixed, key=lambda c: c['growth_bytes'], default=None)
    later = [c for c in cohorts if dominant and c['line'] > dominant['line']
             and c['admissions'] == 1 and c['growth_bytes'] > 512 * 1024**2]
    blocked = sorted(waits.values(), key=lambda w: (w['words'], w['id']))
    first = json.loads((run / 'cgroup-memory-first.json').read_text())
    exit_sample = json.loads((run / 'cgroup-memory-exit.json').read_text())
    before = first['cgroup']['counters']['memory.events']
    after = exit_sample['cgroup']['counters']['memory.events']
    checkpoints = [json.loads(line) for line in (run / 'checkpoints.jsonl').read_text().splitlines()]
    first_present = next((event for event in checkpoints
                          if event.get('stage') == 'first-guest-present'), None)
    return dict(
        schema='driver-cohort-learning-v1', capture=run.name,
        revision=manifest['revision'], executable=manifest['executable'],
        native_code=manifest['native_code'], result=result,
        log=dict(bytes=len(raw), sha256=hashlib.sha256(raw).hexdigest()),
        complete_cohorts=len(cohorts), incomplete_members=len(members),
        dominant_mixed_cohort=dominant, later_single_member_cohorts=later,
        first_guest_present=first_present,
        recorded_no_active_driver_waits=dict(
            distinct_requests=len(blocked),
            observed_request_bytes=sorted(set(w['requested_bytes'] for w in blocked)),
            smallest=blocked[:3], largest=blocked[-3:]),
        memory_events_delta={k: after[k] - before.get(k, 0) for k in after},
        memory_peak_bytes=exit_sample['cgroup']['values']['memory.peak'],
        boundary='Kernel charge growth covers the entire cgroup, not one job. Wait rows are each request\'s last logged zero-active wait, not a simultaneous pending queue. Presentation and gameplay require their separate evidence.')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('run', type=Path)
    parser.add_argument('--output', type=Path)
    args = parser.parse_args()
    data = json.dumps(summarise(args.run), indent=2) + '\n'
    if args.output:
        args.output.write_text(data)
    else:
        print(data, end='')


if __name__ == '__main__':
    main()
