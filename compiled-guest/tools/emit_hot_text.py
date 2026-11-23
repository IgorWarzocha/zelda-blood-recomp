#!/usr/bin/env python3
"""Issue startup admission only for the exact ordered member of a real layout pair."""
import argparse
from hashlib import file_digest
from pathlib import Path

from text_layout import companion_path, hot_rx_admission, inspect, private_write, read_json


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('layout_receipt', type=Path)
    parser.add_argument('ordered_dso', type=Path)
    args = parser.parse_args()
    if args.ordered_dso.suffix != '.so' or args.ordered_dso.is_symlink():
        parser.error('provide the frozen regular ordered .so, not a symlink')
    receipt = read_json(args.layout_receipt)
    ordered = receipt['ordered']
    admission = hot_rx_admission(receipt)
    if not admission:
        raise ValueError('layout receipt does not qualify a bounded ordered prefix')
    with args.ordered_dso.open('rb') as source:
        sha = file_digest(source, 'sha256').hexdigest()
    image = inspect(args.ordered_dso, aligned=True)
    rx = image.rx
    geometry = (rx.p_offset, rx.p_vaddr, rx.p_filesz, rx.p_align)
    if (sha != ordered['sha256'] or image.build_id != ordered['build_id']
            or geometry != tuple(ordered[k] for k in ('rx_file_offset', 'rx_vaddr', 'rx_size', 'rx_align'))):
        raise ValueError('ordered DSO identity or ELF RX segment differs from the receipt')
    sidecar = companion_path(args.ordered_dso)
    private_write(sidecar, admission)
    print(sidecar)


if __name__ == '__main__':
    main()
