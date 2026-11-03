# Генератор демо-heightmap: 16-бит grayscale PNG на чистом stdlib.
# Холмы: три синусоидальные октавы (детерминировано), нормализация 0..65535.
import math
import struct
import zlib

W = H = 512
values = []
for iz in range(H):
    row = []
    for ix in range(W):
        x = (ix / (W - 1)) * 2.0 - 1.0
        z = (iz / (H - 1)) * 2.0 - 1.0
        h = (
            0.55 * math.sin(x * 3.1 + 0.7) * math.cos(z * 2.3 - 0.4)
            + 0.30 * math.sin(x * 7.7 - 1.9) * math.cos(z * 6.1 + 2.2)
            + 0.15 * math.sin(x * 15.3 + 4.0) * math.cos(z * 14.7 - 3.1)
        )
        # Края картины приплюснуть к середине диапазона — береговая линия.
        edge = max(abs(x), abs(z))
        h = h * max(0.0, 1.0 - edge ** 6) * 0.5 + 0.5
        row.append(max(0, min(65535, int(h * 65535))))
    values.append(row)

raw = b""
for row in values:
    raw += b"\x00"  # фильтр: None
    for v in row:
        raw += struct.pack(">H", v)

def chunk(tag, data):
    c = tag + data
    return struct.pack(">I", len(data)) + c + struct.pack(">I", zlib.crc32(c) & 0xFFFFFFFF)

png = (
    b"\x89PNG\r\n\x1a\n"
    + chunk(b"IHDR", struct.pack(">IIBBBBB", W, H, 16, 0, 0, 0, 0))
    + chunk(b"IDAT", zlib.compress(raw, 6))
    + chunk(b"IEND", b"")
)
out = "assets/terrains/src/demo_hills.png"
import os
os.makedirs(os.path.dirname(out), exist_ok=True)
with open(out, "wb") as f:
    f.write(png)
print(f"{out}: {W}x{H}, {len(png)} bytes")
