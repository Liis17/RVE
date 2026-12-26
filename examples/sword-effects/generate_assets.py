"""Deterministic models and textures of the example. Run with Python 3 from any directory."""
from base64 import b64encode
from math import cos, hypot, pi, sin, sqrt
from pathlib import Path
from random import Random
import json
import struct
import zlib

ASSETS = Path(__file__).resolve().parent / "Assets"


def chunk(kind, data):
    return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))


def write_png(name, width, height, pixel):
    rows = bytearray()
    for y in range(height):
        rows.append(0)
        for x in range(width):
            rows.extend(max(0, min(255, round(value))) for value in pixel(x, y))
    png = b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">2I5B", width, height, 8, 6, 0, 0, 0))
    png += chunk(b"IDAT", zlib.compress(bytes(rows), 9)) + chunk(b"IEND", b"")
    (ASSETS / "textures" / name).write_bytes(png)


def normal(face):
    a, b, c = face[:3]
    u = [b[i] - a[i] for i in range(3)]
    v = [c[i] - a[i] for i in range(3)]
    n = [u[1] * v[2] - u[2] * v[1], u[2] * v[0] - u[0] * v[2], u[0] * v[1] - u[1] * v[0]]
    length = sqrt(sum(value * value for value in n))
    return [value / length for value in n]


def write_gltf(name, faces, uv_scale=None):
    """Flat-shaded model from convex faces listed counter-clockwise when seen from outside."""
    positions, normals, uvs = [], [], []
    for face in faces:
        for i in range(1, len(face) - 1):
            for point in (face[0], face[i], face[i + 1]):
                positions.append(point)
                normals.append(normal(face))
                if uv_scale:
                    uvs.append((point[0] * uv_scale, point[2] * uv_scale))
    streams = [("POSITION", "VEC3", positions), ("NORMAL", "VEC3", normals)]
    if uv_scale:
        streams.append(("TEXCOORD_0", "VEC2", uvs))
    data, views, accessors, attributes = b"", [], [], {}
    for semantic, kind, values in streams:
        blob = b"".join(struct.pack("<%df" % len(value), *value) for value in values)
        views.append({"buffer": 0, "byteOffset": len(data), "byteLength": len(blob)})
        accessor = {"bufferView": len(views) - 1, "componentType": 5126, "count": len(values), "type": kind}
        if semantic == "POSITION":
            single = [struct.unpack("<3f", struct.pack("<3f", *value)) for value in values]
            accessor["min"] = [min(value[i] for value in single) for i in range(3)]
            accessor["max"] = [max(value[i] for value in single) for i in range(3)]
        attributes[semantic] = len(accessors)
        accessors.append(accessor)
        data += blob
    document = {
        "asset": {"version": "2.0", "generator": "generate_assets.py"},
        "scene": 0,
        "scenes": [{"nodes": [0]}],
        "nodes": [{"mesh": 0}],
        "meshes": [{"primitives": [{"attributes": attributes, "material": 0}]}],
        "materials": [{"pbrMetallicRoughness": {"metallicFactor": 0.0, "roughnessFactor": 0.85}}],
        "buffers": [{
            "byteLength": len(data),
            "uri": "data:application/octet-stream;base64," + b64encode(data).decode("ascii"),
        }],
        "bufferViews": views,
        "accessors": accessors,
    }
    text = json.dumps(document, indent=1) + "\n"
    (ASSETS / "models" / name).write_bytes(text.encode("ascii"))


def chamfered(bevel, shape=lambda x, y, z: (x, y, z)):
    """Unit cube with cut edges and corners; `shape` moves the finished vertices."""
    h, i = 0.5, 0.5 - bevel
    faces = []
    for axis in range(3):
        a, b = [other for other in range(3) if other != axis]

        def point(main, first, second):
            value = [0.0, 0.0, 0.0]
            value[axis], value[a], value[b] = main, first, second
            return tuple(value)

        for s in (-1, 1):
            faces.append([point(s * h, -i, -i), point(s * h, i, -i), point(s * h, i, i), point(s * h, -i, i)])
            # The cut edges run along `axis`.
            for t in (-1, 1):
                faces.append([point(-i, s * h, t * i), point(i, s * h, t * i),
                              point(i, s * i, t * h), point(-i, s * i, t * h)])
    for x in (-1, 1):
        for y in (-1, 1):
            for z in (-1, 1):
                faces.append([(x * h, y * i, z * i), (x * i, y * h, z * i), (x * i, y * i, z * h)])
    # The body is convex around the origin, so outside faces look away from it.
    turned = [face if sum(n * p for n, p in zip(normal(face), face[0])) > 0 else face[::-1] for face in faces]
    return [[shape(*vertex) for vertex in face] for face in turned]


def rubble():
    random = Random(7)
    offsets = {}

    def shape(x, y, z):
        key = (round(x, 4), round(y, 4), round(z, 4))
        if key not in offsets:
            offsets[key] = [random.uniform(-0.07, 0.07) for _ in range(3)]
        return tuple(value + offset for value, offset in zip((x, y, z), offsets[key]))

    # Moved corners bend the faces, so split them into flat triangles.
    return [[face[0], face[n], face[n + 1]] for face in chamfered(0.13, shape) for n in range(1, len(face) - 1)]


def blade():
    """Broad double-edged blade along +Z, one metre long before the scene scales it."""
    outline = [(0.0, 0.075), (0.16, 0.095), (0.21, 0.072), (0.74, 0.085), (1.0, 0.0)]
    faces = []
    for x in (-0.018, 0.018):
        for s in (-1, 1):
            for (z0, w0), (z1, w1) in zip(outline, outline[1:]):
                x1, flat0, flat1 = (x if w1 else 0.0), min(w0, 0.045), min(w1, 0.045)
                center0, ridge0, edge0 = (x, 0.0, z0), (x, s * flat0, z0), (0.0, s * w0, z0)
                center1, ridge1, edge1 = (x1, 0.0, z1), (x1, s * flat1, z1), (0.0, s * w1, z1)
                if w1:
                    faces += [[center0, ridge0, ridge1, center1], [ridge0, edge0, edge1, ridge1]]
                else:
                    faces += [[center0, ridge0, center1], [ridge0, edge0, center1]]
    return [face if normal(face)[0] * sum(point[0] for point in face) > 0 else face[::-1] for face in faces]


def floor():
    x, y, z = 24.0, 0.4, 16.0
    top = [(-x, 0.0, z), (x, 0.0, z), (x, 0.0, -z), (-x, 0.0, -z)]
    sides = [[a, (a[0], -y, a[2]), (b[0], -y, b[2]), b] for a, b in zip(top, top[1:] + top[:1])]
    return [top] + sides


def noise(seed, cells_x, cells_y):
    """Value noise that repeats after `cells` cells."""
    random = Random(seed)
    grid = [[random.random() for _ in range(cells_x)] for _ in range(cells_y)]

    def at(x, y):
        x0, y0 = int(x), int(y)
        fx, fy = x - x0, y - y0
        fx, fy = fx * fx * (3 - 2 * fx), fy * fy * (3 - 2 * fy)
        rows = [grid[(y0 + n) % cells_y] for n in (0, 1)]
        low, high = [row[x0 % cells_x] * (1 - fx) + row[(x0 + 1) % cells_x] * fx for row in rows]
        return low * (1 - fy) + high * fy

    return at


def floor_texture():
    """One repeat covers 4 by 4 metres: four slabs with thin joints."""
    coarse, fine = noise(1, 8, 8), noise(2, 64, 64)

    def pixel(x, y):
        joint = min(x % 128, 128 - x % 128, y % 128, 128 - y % 128)
        slab = [0, 5, 7, 2][x // 128 + 2 * (y // 128)]
        value = 150 + slab + 12 * (coarse(x / 32, y / 32) - 0.5) + 10 * (fine(x / 4, y / 4) - 0.5)
        value *= 0.72 if joint < 1 else 1.0
        return value, value * 0.985, value * 0.95, 255

    write_png("floor.png", 256, 256, pixel)


def groove_texture():
    """U runs along the cut, V across it: ragged dark core with pale crushed edges."""
    width, height = 256, 32
    edge, grain = noise(3, 32, 2), noise(4, 128, 16)

    def pixel(x, y):
        v = abs((y + 0.5) / height * 2 - 1)
        half = 0.42 + 0.30 * edge(x / 8, 0.0 if y < height / 2 else 1.0)
        core = max(0.0, min(1.0, (half - v) * 6))
        rim = max(0.0, 1 - abs(v - half - 0.08) * 7) * (0.4 + 0.6 * grain(x / 2, y / 2))
        rim *= max(0.0, min(1.0, (1 - v) * 6))
        shade = 24 + 26 * grain(x / 2, y / 2)
        color = shade * core + 205 * (1 - core)
        return color, color * 0.96, color * 0.9, 255 * max(core * 0.95, rim * 0.7)

    write_png("groove.png", width, height, pixel)


def arc_texture():
    """V = 1 is the tip of the blade: bright outer edge that melts towards the hilt."""
    streak = noise(5, 2, 24)

    def pixel(x, y):
        v = (y + 0.5) / 128
        body = max(0.0, (v - 0.12) / 0.88) ** 2.2 * (0.45 + 0.4 * streak(0.0, v * 24))
        rim = max(0.0, 1 - abs(v - 0.955) / 0.045)
        return 255, 255, 255, 255 * min(1.0, body + rim * 0.75) * min(1.0, (1 - v) * 40)

    write_png("arc.png", 8, 128, pixel)


def crack_texture():
    """The crack runs from the bottom of the image to the top; branches leave it at sharp angles."""
    width, height = 384, 812
    random = Random(23)
    alpha = [[0.0] * width for _ in range(height)]

    def stroke(a, b, wa, wb):
        reach = max(wa, wb) + 1.5
        length = (b[0] - a[0]) ** 2 + (b[1] - a[1]) ** 2
        for y in range(max(0, int(min(a[1], b[1]) - reach)), min(height, int(max(a[1], b[1]) + reach) + 1)):
            for x in range(max(0, int(min(a[0], b[0]) - reach)), min(width, int(max(a[0], b[0]) + reach) + 1)):
                k = ((x - a[0]) * (b[0] - a[0]) + (y - a[1]) * (b[1] - a[1])) / length
                k = max(0.0, min(1.0, k))
                distance = hypot(x - a[0] - (b[0] - a[0]) * k, y - a[1] - (b[1] - a[1]) * k)
                cover = max(0.0, min(1.0, wa + (wb - wa) * k + 0.5 - distance))
                alpha[y][x] = max(alpha[y][x], cover)

    def branch(point, heading, length, thickness, depth):
        steps = max(3, int(length / 26))
        wide = thickness
        for step in range(steps):
            turn = heading + random.uniform(-0.62, 0.62)
            size = length / steps * random.uniform(0.75, 1.25)
            following = (point[0] + sin(turn) * size, point[1] - cos(turn) * size)
            narrow = thickness * (1 - (step + 1) / steps) ** 0.7
            stroke(point, following, wide, narrow)
            if depth and random.random() < (0.62 if depth > 1 else 0.38):
                side = random.choice((-1, 1)) * random.uniform(0.55, 1.05)
                branch(following, heading + side, length * random.uniform(0.2, 0.36), narrow * 0.62, depth - 1)
            point, wide = following, narrow

    hit = (width / 2, height * 0.78)
    branch(hit, 0.0, height * 0.74, 10.0, 2)
    for heading in (0.75, -0.7, 1.5, -1.45, 2.5, -2.3, pi):
        branch(hit, heading, random.uniform(105, 165), 6.5, 1)
    grain = noise(6, 96, 203)

    def pixel(x, y):
        # A smooth border keeps the image away from the faces of the decal box.
        border = min(1.0, min(x, width - 1 - x, y, height - 1 - y) / 10)
        shade = 13 + 14 * grain(x / 4, y / 4) if alpha[y][x] else 20
        return shade, shade * 0.93, shade * 0.86, 255 * alpha[y][x] * border * 0.96

    write_png("crack.png", width, height, pixel)


write_gltf("block.gltf", chamfered(0.09))
write_gltf("keystone.gltf", chamfered(0.08, lambda x, y, z: (x * (0.78 + 0.44 * y), y, z * (0.86 + 0.28 * y))))
write_gltf("rubble.gltf", rubble())
write_gltf("blade.gltf", blade())
write_gltf("floor.gltf", floor(), uv_scale=0.25)
floor_texture()
groove_texture()
arc_texture()
crack_texture()
