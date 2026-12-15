"""Draw the app icon (1024x1024 PNG) with pure Python: graphite rounded square + white mouse outline.
Usage: python tools/make_icon.py app/app-icon.png
"""
import struct
import sys
import zlib

N = 1024
BG = (28, 30, 33, 255)
FG = (236, 236, 230, 255)
ACCENT = (190, 242, 100, 255)


def inside_rrect(x, y, x0, y0, x1, y1, r):
    if x < x0 or x > x1 or y < y0 or y > y1:
        return False
    cx = min(max(x, x0 + r), x1 - r)
    cy = min(max(y, y0 + r), y1 - r)
    return (x - cx) ** 2 + (y - cy) ** 2 <= r * r


def pixel(x, y):
    if not inside_rrect(x, y, 32, 32, N - 32, N - 32, 200):
        return (0, 0, 0, 0)
    # mouse body: rounded rect outline
    outer = inside_rrect(x, y, 312, 190, 712, 834, 200)
    inner = inside_rrect(x, y, 356, 234, 668, 790, 156)
    if outer and not inner:
        return FG
    # split line between buttons
    if 500 <= x <= 524 and 234 <= y <= 470:
        return FG
    # wheel (accent)
    if inside_rrect(x, y, 482, 300, 542, 420, 30):
        return ACCENT
    return BG


def png(path):
    rows = bytearray()
    for y in range(N):
        rows.append(0)
        for x in range(N):
            rows.extend(pixel(x, y))

    def chunk(t, d):
        return struct.pack(">I", len(d)) + t + d + struct.pack(">I", zlib.crc32(t + d) & 0xFFFFFFFF)

    data = b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", N, N, 8, 6, 0, 0, 0))
    data += chunk(b"IDAT", zlib.compress(bytes(rows), 9)) + chunk(b"IEND", b"")
    open(path, "wb").write(data)


if __name__ == "__main__":
    png(sys.argv[1])
