# Generate the grayscale Surge foil stroke mask (seed 40, 38 degrees).
# Run from the repository root:
# python3 scripts/gen-surge-foil-texture.py client/src/components/animation/cardVfx/surgeFoilStrokes.png 38 40
import math, random, struct, zlib, sys
W, H = 360, 504
seed = int(sys.argv[3]) if len(sys.argv) > 3 else 40
deg = float(sys.argv[2]) if len(sys.argv) > 2 else 38
random.seed(seed)
th = math.radians(deg)
dx, dy = math.cos(th), -math.sin(th)      # along stroke (rising to the right)
nx, ny = math.sin(th), math.cos(th)       # across stroke
G = {}
def lat(i, j, o):
    k = (i, j, o)
    if k not in G:
        G[k] = random.random()
    return G[k]
def smooth(t): return t * t * (3 - 2 * t)
def vnoise(u, v, o):
    i, j = math.floor(u), math.floor(v); fu, fv = smooth(u - i), smooth(v - j)
    a, b = lat(i, j, o), lat(i + 1, j, o); c, d = lat(i, j + 1, o), lat(i + 1, j + 1, o)
    return (a + (b - a) * fu) * (1 - fv) + (c + (d - c) * fu) * fv
vals = []
for y in range(H):
    for x in range(W):
        t = x * dx + y * dy          # along
        n = x * nx + y * ny          # across
        # strongly anisotropic: stretched ~10x along the stroke
        s = (0.55 * vnoise(t / 95.0, n / 11.0, 0) + 0.3 * vnoise(t / 48.0, n / 6.0, 1)
             + 0.15 * vnoise(t / 22.0, n / 3.2, 2))
        # feathered wisps: slight shear so strokes curve and taper
        w = vnoise(t / 160.0 + n / 90.0, n / 28.0, 3)
        vals.append(s * (0.6 + 0.4 * w))
lo, hi = min(vals), max(vals)
rows = []
for y in range(H):
    row = bytearray([0])
    for x in range(W):
        v = (vals[y * W + x] - lo) / (hi - lo)
        # streak cores are the high end; contrast curve keeps soft feathered edges
        a = max(0.0, min(1.0, (v - 0.34) / 0.44)) ** 1.4
        row += bytes([int(255 * a)])
    rows.append(bytes(row))
def chunk(t, d): return struct.pack('>I', len(d)) + t + d + struct.pack('>I', zlib.crc32(t + d) & 0xffffffff)
open(sys.argv[1], 'wb').write(b'\x89PNG\r\n\x1a\n' + chunk(b'IHDR', struct.pack(">IIBBBBB", W, H, 8, 0, 0, 0, 0)) + chunk(b'IDAT', zlib.compress(b''.join(rows), 9)) + chunk(b'IEND', b''))
