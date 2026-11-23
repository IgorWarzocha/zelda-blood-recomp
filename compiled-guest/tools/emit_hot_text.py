#!/usr/bin/env python3
"""Issue startup admission only for the exact ordered member of a real layout pair."""
import argparse
from hashlib import file_digest
from pathlib import Path

from text_layout import HUGE, inspect, private_write, read_json


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('layout_receipt', type=Path)
    parser.add_argument('ordered_dso', type=Path)
    parser.add_argument('sidecar', type=Path)
    args = parser.parse_args()
    receipt = read_json(args.layout_receipt)
    ordered, control = receipt['ordered'], receipt['unordered']
    pages = ordered['prefix_90pct_2mib_pages']
    if (type(pages) is not int or not 1 <= pages <= 8
            or pages >= control['prefix_90pct_2mib_pages']
            or not 0 < receipt['matched_samples'] <= receipt['profile']['function_samples']):
        raise ValueError('layout receipt does not qualify a bounded ordered prefix')
    with args.ordered_dso.open('rb') as source:
        sha = file_digest(source, 'sha256').hexdigest()
    image = inspect(args.ordered_dso, aligned=True)
    rx = image.rx
    geometry = (rx.p_offset, rx.p_vaddr, rx.p_filesz, rx.p_align)
    length = pages * HUGE
    if (sha != ordered['sha256'] or image.build_id != ordered['build_id']
            or geometry != tuple(ordered[k] for k in ('rx_file_offset', 'rx_vaddr', 'rx_size', 'rx_align'))
            or length >= rx.p_filesz):
        raise ValueError('ordered DSO identity or ELF RX segment differs from the receipt')
    private_write(args.sidecar, f'ZELDAHOT01 {sha} {image.build_id} '
                  f'{rx.p_offset:x} {rx.p_vaddr:x} {rx.p_filesz:x} {length:x}\n')


if __name__ == '__main__':
    main()
