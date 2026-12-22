"""Рисует assets/icon.ico: чёрный скруглённый квадрат, белая стрелка вниз и черта."""
import struct, zlib, pathlib

def inside(x, y):  # координаты 0..1 -> (r,g,b,a) одного сэмпла
    r, m = 0.22, 0.02
    cx = min(max(x, m + r), 1 - m - r); cy = min(max(y, m + r), 1 - m - r)
    if (x - cx) ** 2 + (y - cy) ** 2 > r * r:
        return None
    stem = 0.44 <= x <= 0.56 and 0.20 <= y <= 0.50
    head = 0.44 <= y <= 0.66 and abs(x - 0.5) <= (0.66 - y)
    bar = 0.27 <= x <= 0.73 and 0.73 <= y <= 0.82
    return 255 if stem or head or bar else 0

def render(n, ss=6):
    rows = []
    for py in range(n):
        row = []
        for px in range(n):
            a = c = 0
            for sy in range(ss):
                for sx in range(ss):
                    v = inside((px + (sx + .5) / ss) / n, (py + (sy + .5) / ss) / n)
                    if v is not None:
                        a += 1; c += v
            row.append((c // a if a else 0, a * 255 // (ss * ss)))
        rows.append(row)
    return rows

def bmp(rows):
    n = len(rows)
    px = b"".join(bytes((c, c, c, a)) for r in reversed(rows) for c, a in r)
    mask = b"\0" * (((n + 31) // 32) * 4 * n)
    return struct.pack("<IiiHHIIiiII", 40, n, n * 2, 1, 32, 0, len(px), 0, 0, 0, 0) + px + mask

def png(rows):
    n = len(rows)
    raw = b"".join(b"\0" + b"".join(bytes((c, a)) for c, a in r) for r in rows)
    ch = lambda t, d: struct.pack(">I", len(d)) + t + d + struct.pack(">I", zlib.crc32(t + d))
    return b"\x89PNG\r\n\x1a\n" + ch(b"IHDR", struct.pack(">IIBBBBB", n, n, 8, 4, 0, 0, 0)) + ch(b"IDAT", zlib.compress(raw, 9)) + ch(b"IEND", b"")

out = pathlib.Path(__file__).parent.parent / "assets"
imgs = [(n, bmp(render(n))) for n in (16, 20, 24, 32, 48)] + [(256, png(render(256, 4)))]
off, head, body = 6 + 16 * len(imgs), struct.pack("<HHH", 0, 1, len(imgs)), b""
for n, d in imgs:
    head += struct.pack("<BBBBHHII", n % 256, n % 256, 0, 0, 1, 32, len(d), off + len(body)); body += d
(out / "icon.ico").write_bytes(head + body)
(out / "icon.png").write_bytes(imgs[-1][1])
