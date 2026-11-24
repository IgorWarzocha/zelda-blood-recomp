#!/usr/bin/env python3
"""Measure Zen 3 instruction supply on existing numeric guest workers in Forest.

Invoke with RUN PID [SECONDS] after confirming the same scene for each leg.
This does not launch, signal, or adjust the game.
"""
import argparse
import json
import os
from pathlib import Path
import re
import select
import signal
import subprocess
import time

from run_memory import CGROUP_ROOT, cgroup_directory, snapshot

EVENTS = ('cycles:u', 'instructions:u', 'bp_l1_tlb_miss_l2_tlb_hit:u',
          'l2_itlb_misses:u', 'ic_fetch_stall.ic_stall_dq_empty:u')


def workers(proc):
    found = {}
    for task in (proc / 'task').iterdir():
        try:
            stat = (task / 'stat').read_text()
        except FileNotFoundError:
            continue
        name, fields = stat.split(' (', 1)[1].rsplit(') ', 1)
        if re.fullmatch(r'guest-\d+', name):
            found[task.name] = dict(name=name, start_ticks=int(fields.split()[19]))
    if not found:
        raise ValueError('no numeric guest workers')
    return found


def hot_receipt(run, manifest):
    """Join the installation receipt to the manifest and demanded sidecar."""
    sidecar = manifest['native_code'].get('hot_rx_sidecar')
    ordinary = manifest['flags'].get('ZELDA_GUEST_ORDINARY_RX') == '1'
    if ordinary:
        return None
    if not sidecar:
        return None
    fields = Path(sidecar).read_text().split()
    magic, sha, build_id, offset, vaddr, filesz, length = fields
    if magic != 'ZELDAHOT01' or sha != manifest['native_code']['sha256']:
        raise ValueError('run did not select the sidecar’s exact ordered DSO')
    offset, vaddr, filesz, length = [int(value, 16) for value in (offset, vaddr, filesz, length)]
    with (run / 'game.err').open() as log:
        lines = [line.removeprefix('guest-hot-text: active ').strip()
                 for line in log if line.startswith('guest-hot-text: active ')]
    if len(lines) != 1:
        raise ValueError('no unique active hot-RX receipt; inspect ordinary fallback in game.err')
    got = dict(field.split('=', 1) for field in lines[0].split())
    lo, hi = int(got['start'], 16), int(got['end'], 16)
    if (got['sha256'], got['build_id'], int(got['file_offset'], 16),
            int(got['elf_vaddr'], 16), int(got['anon_huge_bytes']), hi - lo) != (
            sha, build_id, offset, vaddr, length, length):
        raise ValueError('live hot-RX identity does not match the sidecar')
    return dict(start=lo, end=hi, offset=offset, filesz=filesz, receipt=got)


def address(section):
    lo, hi = section.splitlines()[0].split()[0].split('-')
    return int(lo, 16), int(hi, 16)


def mapping(proc, dso, hot):
    sections = re.split(r'(?m)(?=^[a-f0-9]+-[a-f0-9]+ )', (proc / 'smaps').read_text())
    found = [entry for entry in sections if entry and
             entry.splitlines()[0].split(maxsplit=5)[1] == 'r-xp' and
             entry.splitlines()[0].endswith(' ' + dso)]
    if len(found) != 1:
        raise ValueError('not one exact manifest DSO RX mapping')
    file = found[0]
    if not ordinary_pages(file):
        raise ValueError('file RX backing is not ordinary 4 KiB')
    prefixes = [entry for entry in sections if entry
                and entry.splitlines()[0].endswith(' [anon:zelda-guest-hot-rx]')]
    if hot is None:
        if prefixes:
            raise ValueError('ordinary control has a live hot RX mapping')
        return dict(file=file)
    lo, hi = hot['start'], hot['end']
    length = hi - lo
    if (address(file) != (hi, lo + ((hot['filesz'] + 4095) & -4096))
            or int(file.splitlines()[0].split()[2], 16) != hot['offset'] + length):
        raise ValueError('original file RX suffix no longer joins the hot prefix')
    if (len(prefixes) != 1 or prefixes[0].splitlines()[0].split()[1] != 'r-xp'
            or address(prefixes[0]) != (lo, hi)):
        raise ValueError('no unique live hot RX prefix')
    kib = re.search(r'(?m)^AnonHugePages:\s+(\d+) kB$', prefixes[0])
    if not kib or int(kib[1]) * 1024 != length:
        raise ValueError('hot RX prefix is no longer fully 2 MiB-backed')
    return dict(file=file, prefix=prefixes[0])

def ordinary_pages(smaps):
    fields = dict(re.findall(r"(?m)^(\w+):\s+(\d+) kB$", smaps))
    return (fields.get("KernelPageSize") == fields.get("MMUPageSize") == "4"
            and fields.get("FilePmdMapped") == "0"
            and fields.get("AnonHugePages") == "0")


def memory_endpoint(proc, expected_ticks, slice_name):
    begin = time.monotonic_ns()
    ticks = int((proc / 'stat').read_text().rsplit(') ', 1)[1].split()[19])
    if ticks != expected_ticks:
        raise ValueError('host process changed since the run receipt')
    group, = [line[3:] for line in (proc / 'cgroup').read_text().splitlines()
              if line.startswith('0::')]
    directory = cgroup_directory(group)
    owned, = [parent for parent in (directory, *directory.parents)
              if parent.name == slice_name]
    return dict(start_ticks=ticks, memory=snapshot('/' + str(owned.relative_to(CGROUP_ROOT))),
                process=(proc / 'smaps_rollup').read_text(),
                monotonic_ns_bounds=[begin, time.monotonic_ns()])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('run', type=Path)
    parser.add_argument('pid', type=int)
    parser.add_argument('seconds', nargs='?', type=float, default=25)
    args = parser.parse_args()
    run = args.run.resolve()
    proc = Path('/proc') / str(args.pid)
    seconds = args.seconds
    if not 5 <= seconds <= 60:
        raise ValueError('sample for 5–60 s')
    manifest = json.loads((run / 'run.json').read_text())
    process = json.loads((run / 'host-process.json').read_text())
    if process['pid'] != args.pid:
        raise ValueError('process ID does not match the owned run')
    if str((proc / 'exe').resolve(strict=True)) != manifest['executable']['path']:
        raise ValueError('process exe does not match run manifest')
    inputs = [json.loads(line) for line in (run / 'input.log').read_text().splitlines()]
    if not any(row['host_pid'] == args.pid and row['press'] == 3 and not row['buttons']
               for row in inputs):
        raise ValueError('PID did not complete the run’s third input pulse')
    if manifest['instrumentation']['frame_causal_armed']:
        raise ValueError('use the ordinary path with causal profiling off')
    dso = manifest['native_code']['path']
    hot = hot_receipt(run, manifest)
    before = workers(proc)
    receipt = dict(pid=int(proc.name), native_code=manifest['native_code'],
                   executable=manifest['executable'], threads=before,
                   hot_rx=hot, rx_before=mapping(proc, dso, hot),
                   scope='user-mode numeric guest workers; includes their host/callback code')
    def memory():
        return memory_endpoint(proc, process['start_ticks'], manifest['cpu_budget']['slice'])

    receipt['memory_before'] = memory()
    os.umask(0o077)
    ctl_read, ctl_write = os.pipe()
    ack_read, ack_write = os.pipe()
    cmd = ['perf', 'stat', '-j', '-i', '-D', '-1', '-t', ','.join(sorted(before)),
           '--control', f'fd:{ctl_read},{ack_write}', '-e', '{' + ','.join(EVENTS) + '}']
    report = run / 'guest-front-end-pmu.private.jsonl'
    diagnostics = run / 'guest-front-end-pmu.perf.log'
    if report.exists():
        raise FileExistsError(report)
    cmd += ['-o', str(report)]
    status = None
    with diagnostics.open('xb') as output:
        perf = subprocess.Popen(cmd, stderr=output, pass_fds=(ctl_read, ack_write))
        os.close(ctl_read)
        os.close(ack_write)

        def mark(command):
            begin = time.monotonic_ns()
            os.write(ctl_write, command + b'\n')
            if not select.select([ack_read], [], [], 5)[0] or os.read(ack_read, 5).rstrip(b'\0') != b'ack\n':
                raise RuntimeError(f'perf did not acknowledge {command!r}')
            return [begin, time.monotonic_ns()]

        try:
            receipt['enable_ack_monotonic_ns'] = mark(b'enable')
            time.sleep(seconds)
            receipt['disable_ack_monotonic_ns'] = mark(b'disable')
        finally:
            if perf.poll() is None:
                perf.send_signal(signal.SIGINT)
            try:
                status = perf.wait(timeout=5)
            except subprocess.TimeoutExpired:
                perf.kill()
                status = perf.wait()
            os.close(ctl_write)
            os.close(ack_read)
            receipt['perf_exit'] = status
            try:
                receipt['stable_workers'] = before == workers(proc)
                receipt['rx_after'] = mapping(proc, dso, hot)
                receipt['memory_after'] = memory()
            finally:
                with (run / 'guest-front-end-pmu-window.private.json').open('x') as file:
                    json.dump(receipt, file, indent=2)
    rows = [json.loads(line) for line in report.read_text().splitlines()]
    if (status not in (0, -signal.SIGINT) or not receipt['stable_workers'] or
            {row['event'] for row in rows} != set(EVENTS) or
            any(float(row['pcnt-running']) < 99 or int(row['event-runtime']) <= 0
                for row in rows)):
        raise ValueError('PMU group or thread coverage incomplete; inspect private receipts')


if __name__ == '__main__':
    main()
