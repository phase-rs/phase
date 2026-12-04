#!/usr/bin/env python3
"""Generate the six approved foil masks from the seeded mockup sources."""

import argparse
import math
from pathlib import Path
import random
import struct
import zlib

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("output_dir", type=Path)
output_dir = parser.parse_args().output_dir
output_dir.mkdir(parents=True, exist_ok=True)
W, H = 360, 504


def png(name, alpha):
    raw = bytearray()
    for y in range(H):
        raw.append(0)
        row = alpha[y * W:(y + 1) * W]
        for a in row:
            a = max(0, min(255, int(round(a * 255))))
            raw += bytes((255, 255, 255, a))
    def chunk(t, d):
        c = struct.pack('>I', len(d)) + t + d
        return c + struct.pack('>I', zlib.crc32(t + d) & 0xffffffff)
    data = b'\x89PNG\r\n\x1a\n' + chunk(b'IHDR', struct.pack('>IIBBBBB', W, H, 8, 6, 0, 0, 0))
    data += chunk(b'IDAT', zlib.compress(bytes(raw), 9)) + chunk(b'IEND', b'')
    (output_dir / name).write_bytes(data)


def smoothstep(a, b, x):
    t = max(0.0, min(1.0, (x - a) / (b - a)))
    return t * t * (3 - 2 * t)


def edge_weight(x, y, band, inner):
    # 1 inside the printed border band, falling to `inner` over the card's middle
    d = min(x, y, W - 1 - x, H - 1 - y)
    return inner + (1 - inner) * (1 - smoothstep(band * 0.6, band * 1.6, d))

# --- Fracture: broken-crystal shards (Delaunay triangles, denser at the border) ---
random.seed(413)
pts = []
while len(pts) < 340:
    x, y = random.random() * W, random.random() * H
    d = min(x, y, W - x, H - y)
    if random.random() < 0.18 + 0.82 * (1 - smoothstep(10, 60, d)):
        pts.append((x, y))
for i in range(9):
    pts += [(i * W / 8, -2), (i * W / 8, H + 2)]
for j in range(1, 12):
    pts += [(-2, j * H / 12), (W + 2, j * H / 12)]

def circumcircle(a, b, c):
    ax, ay = a
    bx, by = b
    cx, cy = c
    d = 2 * (ax * (by - cy) + bx * (cy - ay) + cx * (ay - by))
    if abs(d) < 1e-9:
        return (0, 0, float('inf'))
    ux = ((ax * ax + ay * ay) * (by - cy) + (bx * bx + by * by) * (cy - ay) + (cx * cx + cy * cy) * (ay - by)) / d
    uy = ((ax * ax + ay * ay) * (cx - bx) + (bx * bx + by * by) * (ax - cx) + (cx * cx + cy * cy) * (bx - ax)) / d
    return (ux, uy, (ax - ux) ** 2 + (ay - uy) ** 2)

P = pts + [(-4000, -4000), (4000 + W, -4000), (W / 2, 8000)]
n = len(pts)
tris = [(n, n + 1, n + 2)]
for i in range(n):
    p = P[i]
    bad = []
    for triangle in tris:
        cx, cy, radius_squared = circumcircle(*(P[index] for index in triangle))
        if (p[0] - cx) ** 2 + (p[1] - cy) ** 2 < radius_squared:
            bad.append(triangle)
    edges = {}
    for t in bad:
        for e in ((t[0], t[1]), (t[1], t[2]), (t[2], t[0])):
            k = tuple(sorted(e))
            edges[k] = edges.get(k, 0) + 1
    tris = [t for t in tris if t not in bad]
    tris += [(a, b, i) for (a, b), c in edges.items() if c == 1]
tris = [t for t in tris if max(t) < n]
lines = [0.0] * (W * H)
facets = [0.0] * (W * H)

def draw_shard_edge(ax, ay, bx, by):
    x0, x1 = int(max(0, min(ax, bx) - 3)), int(min(W - 1, max(ax, bx) + 3))
    y0, y1 = int(max(0, min(ay, by) - 3)), int(min(H - 1, max(ay, by) + 3))
    vx, vy = bx - ax, by - ay
    L2 = vx * vx + vy * vy or 1
    for y in range(y0, y1 + 1):
        for x in range(x0, x1 + 1):
            t = max(0, min(1, ((x + .5 - ax) * vx + (y + .5 - ay) * vy) / L2))
            d = math.hypot(x + .5 - ax - t * vx, y + .5 - ay - t * vy)
            v = 1 - smoothstep(0.5, 1.7, d)
            k = y * W + x
            if v > lines[k]:
                lines[k] = v

done = set()
for t in tris:
    a, b, c = (P[i] for i in t)
    for e in ((t[0], t[1]), (t[1], t[2]), (t[2], t[0])):
        k = tuple(sorted(e))
        if k not in done:
            done.add(k)
            draw_shard_edge(*P[k[0]], *P[k[1]])
    br = 0.12 + 0.88 * random.random() ** 2
    x0, x1 = int(max(0, min(a[0], b[0], c[0]))), int(min(W - 1, max(a[0], b[0], c[0])))
    y0, y1 = int(max(0, min(a[1], b[1], c[1]))), int(min(H - 1, max(a[1], b[1], c[1])))
    den = (b[1] - c[1]) * (a[0] - c[0]) + (c[0] - b[0]) * (a[1] - c[1]) or 1e-9
    for y in range(y0, y1 + 1):
        for x in range(x0, x1 + 1):
            px, py = x + .5, y + .5
            l1 = ((b[1] - c[1]) * (px - c[0]) + (c[0] - b[0]) * (py - c[1])) / den
            l2 = ((c[1] - a[1]) * (px - c[0]) + (a[0] - c[0]) * (py - c[1])) / den
            if l1 >= 0 and l2 >= 0 and l1 + l2 <= 1:
                facets[y * W + x] = br
for y in range(H):
    for x in range(W):
        k = y * W + x
        # the black info strip along the bottom stays bare
        w = edge_weight(x, y, 30, 0.16) * (1 - smoothstep(0.900 * H, 0.915 * H, y))
        lines[k] *= w
        facets[k] *= w
png('fracture-lines.png', lines)
png('fracture-facets.png', facets)

# --- Galaxy: scattered stars in two twinkle sets ---
random.seed(528)
for name, count in (('galaxy-stars-a.png', 700), ('galaxy-stars-b.png', 520)):
    a = [0.0] * (W * H)
    for _ in range(count):
        cx, cy = random.random() * W, random.random() * H
        r = 0.55 + random.random() ** 3 * 1.7
        peak = 0.45 + 0.55 * random.random()
        rr = int(r * 2.5) + 1
        for y in range(max(0, int(cy) - rr), min(H, int(cy) + rr + 1)):
            for x in range(max(0, int(cx) - rr), min(W, int(cx) + rr + 1)):
                d = math.hypot(x + 0.5 - cx, y + 0.5 - cy)
                v = peak * math.exp(-(d / r) ** 2)
                k = y * W + x
                if v > a[k]:
                    a[k] = v
    png(name, a)

# --- Etched: where the metal shows (frame and border full, art matte) ---

def rect_inside(x, y, x0, y0, x1, y1, soft):
    d = min(x - x0, y - y0, x1 - x, y1 - y)
    return smoothstep(-soft, soft, d)

frame = []
for y in range(H):
    for x in range(W):
        art = rect_inside(x, y, 0.078 * W, 0.112 * H, 0.922 * W, 0.556 * H, 2.5)
        text = rect_inside(x, y, 0.075 * W, 0.625 * H, 0.925 * W, 0.915 * H, 2.5)
        v = 1.0 - 0.9 * art - 0.7 * text
        frame.append(v)
png('etched-frame.png', frame)

# --- Frost: fine grain for the etched metal ---
random.seed(460)
G = {}

def lat(i, j):
    if (i, j) not in G:
        G[(i, j)] = random.random()
    return G[(i, j)]

def vnoise(u, v):
    i, j = math.floor(u), math.floor(v)
    fu, fv = u - i, v - j
    fu, fv = fu * fu * (3 - 2 * fu), fv * fv * (3 - 2 * fv)
    a, b, c, d = lat(i, j), lat(i + 1, j), lat(i, j + 1), lat(i + 1, j + 1)
    return (a + (b - a) * fu) * (1 - fv) + (c + (d - c) * fu) * fv

frost = []
for y in range(H):
    for x in range(W):
        n = 0.55 * random.random() + 0.3 * vnoise(x / 2.2, y / 2.2) + 0.15 * vnoise(x / 7.0, y / 7.0)
        frost.append(smoothstep(0.3, 0.85, n))
png('etched-frost.png', frost)
