"""One native worker budget shared by all independently admitted modules."""
from contextlib import contextmanager
import os
from pathlib import Path


def available_workers():
    count = len(os.sched_getaffinity(0))
    # Respect both an owned build scope and its aggregate desktop CPU envelope.
    # A child may have no quota of its own while an ancestor supplies the limit.
    root = Path('/sys/fs/cgroup')
    for row in Path('/proc/self/cgroup').read_text().splitlines():
        hierarchy, controllers, group = row.split(':', 2)
        if hierarchy != '0' or controllers:
            continue
        current = root / group.lstrip('/')
        while current.is_relative_to(root):
            quota = current / 'cpu.max'
            if quota.is_file():
                limit, period = quota.read_text().split()
                if limit != 'max':
                    count = min(count, max(1, int(limit) // int(period)))
            if current == root:
                break
            current = current.parent
    return max(1, count)


@contextmanager
def worker_budget(count):
    descriptors = []
    try:
        for capacity in (count, min(count * 64, 4096)):
            read, write = os.pipe()
            descriptors.extend((read, write))
            # CPU and output-storage credits have separate lifetimes. A slow
            # prefix may retain bounded completed output without retaining CPU.
            if not 0 < capacity <= os.fpathconf(write, 'PC_PIPE_BUF'):
                raise ValueError('native worker budget exceeds the jobserver pipe capacity')
            if os.write(write, bytes([1]) * capacity) != capacity:
                raise OSError('incomplete native jobserver initialisation')
        yield tuple(descriptors)
    finally:
        for descriptor in descriptors:
            os.close(descriptor)
