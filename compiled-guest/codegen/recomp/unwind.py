"""Original AArch64 procedure extents from bounded .eh_frame records.

CIE augmentation fields follow LLVM's DWARFDebugFrame.cpp and the LSB
exception-frame format. We only need the FDE encoding, not unwind execution.
Unknown encodings leave the original public fragments intact.
"""
import struct


class Cursor:
    def __init__(self, image, offset, end):
        self.image, self.offset, self.end = image, offset, end

    def byte(self):
        if self.offset >= self.end:
            raise ValueError('truncated CIE')
        value = self.image[self.offset]
        self.offset += 1
        return value

    def leb(self):
        value = 0
        for shift in range(0, 70, 7):
            byte = self.byte()
            value |= (byte & 0x7f) << shift
            if not byte & 0x80:
                return value
        raise ValueError('oversized CIE LEB field')

    def skip(self, count):
        if count < 0 or self.offset + count > self.end:
            raise ValueError('truncated CIE augmentation')
        self.offset += count


def fde_encoding(image, cie, record):
    if not 0 <= cie <= record - 9:
        return None
    length, identifier = struct.unpack_from('<II', image, cie)
    end = cie + 4 + length
    if identifier != 0 or length < 9 or end > record:
        return None
    cursor = Cursor(image, cie + 8, end)
    if cursor.byte() != 1:
        return None
    augmentation = bytearray()
    while value := cursor.byte():
        augmentation.append(value)
    if not augmentation.startswith(b'z') or len(set(augmentation)) != len(augmentation):
        return None
    cursor.leb()  # code alignment
    cursor.leb()  # signed data alignment, unused for the procedure extent
    cursor.byte()  # version-one return register
    size = cursor.leb()
    augmentation_end = cursor.offset + size
    if augmentation_end > end:
        return None
    cursor.end = augmentation_end
    encoding = None
    for kind in augmentation[1:]:
        if kind == ord('R'):
            encoding = cursor.byte()
        elif kind == ord('L'):
            cursor.byte()
        elif kind == ord('P'):
            pointer = cursor.byte()
            # Personality bytes only occupy the augmentation. They are not
            # dereferenced or allowed to determine the procedure's address.
            width = {0x00: 8, 0x03: 4, 0x04: 8, 0x0b: 4, 0x0c: 8}.get(pointer & 0x0f)
            if width is None or pointer == 0xff or pointer & 0x70 not in (0, 0x10, 0x30):
                return None
            cursor.skip(width)
        elif kind not in (ord('B'), ord('G')):
            return None
    return encoding if cursor.offset == augmentation_end else None


def procedure_extent(image, base, entry, record, text_start, text_end):
    try:
        if not 0 <= record <= len(image) - 17:
            return None
        length, distance = struct.unpack_from('<II', image, record)
        cie = record + 4 - distance
        if length < 13 or record + 4 + length > len(image):
            return None
        # The admitted image uses PC-relative signed words. Extent is a raw
        # signed word with the application bits removed, not another pointer.
        if fde_encoding(image, cie, record) != 0x1b:
            return None
        relative, size = struct.unpack_from('<ii', image, record + 8)
        end = entry + size
        if (base + record + 8 + relative == entry
                and text_start <= entry < end <= text_end
                and entry % 4 == 0 and end % 4 == 0):
            return end
    except (ValueError, IndexError, struct.error):
        pass
    return None
