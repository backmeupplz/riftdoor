"""The places the door leads to. Metres, z up; the front door stands at the origin and is entered along +y."""
import math, random
import numpy as np
from mathutils import Matrix, Vector, noise
from kit import *

T, R, rad = Matrix.Translation, Matrix.Rotation, math.radians
DW, DH = 1.0, 2.15  # the opening of every door
FONT = None  # a file with the site's own, set by build.py

INK, TEAL, CORAL, CREAM, MUSTARD, MINT = "#14313a", "#1f5b66", "#e8613f", "#f6dfbd", "#eaa93c", "#7dffcf"


def smooth(a, b, x):
    t = min(1, max(0, (x - a) / (b - a)))
    return t * t * (3 - 2 * t)


def wave(x, y, z):
    """Blender's noise without its steps: it only knows every 1/1024, and light along a slope would show that."""
    i, j = math.floor(x * 1024), math.floor(y * 1024)
    u, v = x * 1024 - i, y * 1024 - j
    a, b, c, d = (noise.noise((p / 1024, q / 1024, z)) for p, q in ((i, j), (i + 1, j), (i, j + 1), (i + 1, j + 1)))
    return (a * (1 - u) + b * u) * (1 - v) + (c * (1 - u) + d * u) * v


def ring(cx, cy, rx, ry, z, m, n=64, name="ring"):
    return new(name, [(cx + rx * math.cos(a), cy + ry * math.sin(a), z) for a in [i * 2 * math.pi / n for i in range(n)]], [tuple(range(n))], m)


def sign(text, at, turn=Matrix(), size=0.052):
    """A name plate, such as houses have. It faces -y."""
    t = T(at) @ turn @ R(rad(90), 4, "X")
    o = words(text, size, mat("#fff1d6", rough=0.4, var=0), t @ T((0, -size * 0.02, 0.0085)), 0.001, FONT)
    bpy.context.view_layer.update()
    w, h = o.dimensions.x + 1.5 * size, size * 2.1
    r, p = h * 0.28, []
    for cx, cy, a0 in ((w / 2 - r, h / 2 - r, 0), (-w / 2 + r, h / 2 - r, 90), (-w / 2 + r, -h / 2 + r, 180), (w / 2 - r, -h / 2 + r, 270)):
        p += [(cx + r * math.cos(rad(a0 + a)), cy + r * math.sin(rad(a0 + a))) for a in (0, 22, 45, 68, 90)]
    return tag([plate(p, 0.008, mat(TEAL, rough=0.25, var=0.03), t, 0.003)], dens=1.8) + tag([o], dens=4)


# ---- outside ---------------------------------------------------------------------------------------------------------

STEPS = [(1.55 - 1.42 * i / 7 + (0.1 if i % 2 else -0.1), -4.75 + 4.0 * i / 7) for i in range(8)]


def dune(x, y):
    """Crests that run towards the horizon, and level ground around the door."""
    d = math.hypot(x, y)
    w = wave(x * 0.016 + 3, y * 0.016, 0.3) * 1.25 + wave(x * 0.045, y * 0.04, 4.2) * 0.28 * (1 - smooth(60, 160, d))
    s = ((x * 0.95 + y * 0.25) / 18 + w + 0.35) % 1
    h = smooth(0, 0.72, s) ** 1.25 if s < 0.72 else 1 - smooth(0.72, 1, s) ** 0.9
    big = h * (2 + 2.6 * smooth(20, 110, d)) * (0.75 + 0.7 * wave(x * 0.012, y * 0.012, 9)) * (1 - smooth(110, 260, d))
    far = (2 + 9 * wave(x * 0.006, y * 0.006, 2)) * smooth(90, 330, d)
    near = 0.12 * wave(x * 0.35, y * 0.35, 1.7) + 0.03 * wave(x * 1.1, y * 1.1, 5)
    return (big + far) * smooth(2.6, 15, d) + near * smooth(0.7, 2.6, math.hypot(x * 0.8, y)) - 0.02


def sand(x, y):
    """The same with what wind and boots did to it, for the light but not for the shape."""
    d = math.hypot(x, y)
    z = dune(x, y)
    if d < 26:
        k = smooth(1.2, 3.4, d) * (1 - smooth(14, 26, d)) * (0.25 + 0.75 * smooth(-0.3, 0.35, wave(x * 0.22, y * 0.22, 7)))
        u = (x * 0.93 + y * 0.42 + 0.55 * wave(x * 0.3, y * 0.3, 2) + 0.05 * wave(x * 1.7, y * 1.7, 6)) * 6.4 % 1
        z += k * 0.017 * (smooth(0, 0.7, u) - smooth(0.7, 1, u))
        for i, (fx, fy) in enumerate(STEPS):
            dx, dy = x - fx, y - fy
            if abs(dx) < 0.35 and abs(dy) < 0.45:
                a = 0.335 + (0.12 if i % 2 else -0.12)
                u, v = dx * math.cos(a) + dy * math.sin(a), -dx * math.sin(a) + dy * math.cos(a)
                e = math.hypot(u / (0.054 + 0.012 * smooth(-0.05, 0.1, v)), v / 0.155)
                z += -0.032 * (1 - smooth(0.72, 1.05, e)) + 0.013 * math.exp(-((e - 1.35) ** 2) * 8)
    return z


def ground(eye, m, radii, rays, height, spread=48, top=0.6):
    """A fan of sand from the eye out. Its uvs give each part of the picture about as many texels as pixels."""
    v, uv, f = [], [], []
    near, far = radii[0], radii[-1]
    for r in radii:
        w = 0.55 * math.log(r / near) / math.log(far / near) + 0.45 * (1 / near - 1 / r) / (1 / near - 1 / far)
        for j in range(rays):
            s = j / (rays - 1)
            a = rad(spread) * (2 * s - 1)
            x, y = eye[0] + r * math.sin(a), eye[1] + r * math.cos(a)
            v.append((x, y, height(x, y)))
            uv.append((0.002 + 0.996 * s, 0.002 + (top - 0.004) * w))
    for i in range(len(radii) - 1):
        for j in range(rays - 1):
            k = i * rays + j
            f.append((k, k + 1, k + rays + 1, k + rays))
    o = new("ground", v, f, m, smooth=True)
    l = o.data.uv_layers.new(name="own")
    l.data.foreach_set("uv", np.array([uv[i] for q in f for i in q], "f4").ravel())
    return tag([o], dens=0, keep=True)[0]


def door_frame(turn=Matrix(), paint="#edc295", sill="#a79fa8"):
    m = mat(paint, rough=0.45, var=0.05)
    w, d0, d1, h = 0.1, -0.09, 0.16, DW / 2
    return [box((-h - w, d0, 0), (-h, d1, DH + w), m, 0.012, turn), box((h, d0, 0), (h + w, d1, DH + w), m, 0.012, turn),
            box((-h - w - 0.03, d0 - 0.02, DH), (h + w + 0.03, d1, DH + w + 0.03), m, 0.014, turn), box((-h, 0.0, 0), (-h + 0.018, 0.04, DH), m, 0.004, turn), box((h - 0.018, 0.0, 0), (h, 0.04, DH), m, 0.004, turn),
            box((-h - w - 0.12, d0 - 0.34, -0.16), (h + w + 0.12, d1, 0.03), mat(sill, rough=0.8, bump=0.35, bscale=18), 0.018, turn)]


def leaf(turn=Matrix(), paint="#1a6f7b", knob="#ffb566", panels=True):
    """Hinged at x=0, y=0 and closed along +x; it opens towards -y."""
    m = mat(paint, rough=0.42, var=0.1, scale=4, stretch=(7, 7, 0.6), bump=0.12, bscale=30)
    t, w, h = 0.045, DW - 0.012, DH - 0.045
    o = [box((0.006, -t, 0.006), (w, 0, h), m, 0.005, turn)]
    for y0, y1 in ((-t - 0.014, -t), (0, 0.014)) if panels else ():
        for z0, z1 in ((0.17, 0.9), (1.08, 1.97)):
            a, b = 0.125, w - 0.115
            o += [box(p, q, m, 0.006, turn) for p, q in (((a, y0, z0), (a + 0.04, y1, z1)), ((b - 0.04, y0, z0), (b, y1, z1)), ((a + 0.04, y0, z0), (b - 0.04, y1, z0 + 0.04)), ((a + 0.04, y0, z1 - 0.04), (b - 0.04, y1, z1)))]
    brass = mat(knob, rough=0.22, var=0, metal=0.85)
    for s, y in ((1, 0), (-1, -t)):
        o.append(spin([(0, 0), (0.03, 0), (0.03, 0.006), (0.011, 0.01), (0.011, 0.034), (0.026, 0.042), (0.032, 0.056), (0.026, 0.07), (0, 0.076)], turn @ Vector((w - 0.066, y, 1.0)), brass, 28, round=2,
                      turn=turn.to_3x3().to_4x4() @ R(rad(-90 * s), 4, "X")))
    return o


def boot(at, yaw, tilt=0, color=MUSTARD):
    t = T(at) @ R(rad(yaw), 4, "Z") @ R(rad(tilt), 4, "Y")
    m = mat(color, rough=0.3, var=0.05, spec=0.5)
    o = [blob([(0, 0.0, 0.055, 0.092, 0.82, 1, 0.95), (0, -0.07, 0.048, 0.085, 0.86, 1.1, 0.78), (0, -0.135, 0.042, 0.08, 0.92, 1, 0.68), (0, 0.012, 0.12, 0.075, 0.8, 0.85, 1.2)], m, 0.011, "boot", t)]
    o.append(spin([(0.05, 0.075), (0.05, 0.12), (0.051, 0.2), (0.056, 0.285), (0.06, 0.29), (0.06, 0.305), (0.053, 0.305), (0.047, 0.2)], (0, 0, 0), m, 24, turn=t @ T((0, 0.012, 0)), name="boot"))
    n = 20
    o.append(plate([(0.052 * math.cos(a) * (1.0 + 0.1 * (math.sin(a) < 0)), -0.06 + 0.125 * math.sin(a)) for a in [i * 2 * math.pi / n for i in range(n)]], 0.018, mat("#7a4a22", rough=0.7), t, 0.003))
    return o


def outside():
    """All but the sand and the leaf."""
    o = tag(door_frame(), keep=True)
    o += tag([box((-0.4, -0.9, -0.02), (0.4, -0.46, 0.022), mat("#b0753f", rough=1, var=0.2, scale=30, bump=0.8, bscale=160), 0.012), words("come in", 0.19, mat("#4a2413", rough=1, var=0.1, scale=60), T((0, -0.685, 0.0225)), 0.001, FONT)], dens=1.3)
    o += tag(boot((0.72, -0.66, 0.0), 200) + boot((0.90, -0.60, 0.0), 172, 0), dens=1.4)
    o += sign("riftdoor", (0, -0.1105, DH + 0.056), size=0.044)
    return o


# ---- home ------------------------------------------------------------------------------------------------------------

HX0, HX1, HY0, HY1, HZ = -2.7, 2.6, 0.16, 4.4, 2.75
LOCK_Y = 2.55  # the middle of the door in its right wall


def shell(x0, x1, y0, y1, z1, wall, floor, ceiling, holes=()):
    """Four walls, floor and ceiling, seen from inside. A hole is (side, from, to, bottom, top); sides are x0 x1 y0 y1."""
    o = []
    for side, at in (("x0", x0), ("x1", x1), ("y0", y0), ("y1", y1)):
        along_y = side[0] == "x"
        a0, a1 = (y0, y1) if along_y else (x0, x1)
        put = (lambda a, z: (at, a, z)) if along_y else (lambda a, z: (a, at, z))
        cells, a = [], a0
        for _, c0, c1, b, t in sorted(h for h in holes if h[0] == side):
            cells += [(a, c0, 0, z1), (c0, c1, 0, b), (c0, c1, t, z1)]
            a = c1
        cells.append((a, a1, 0, z1))
        v, f = [], []
        for q0, q1, b, t in cells:
            if q1 - q0 < 1e-6 or t - b < 1e-6:
                continue
            k = len(v)
            v += [put(q0, b), put(q1, b), put(q1, t), put(q0, t)]
            f.append((k, k + 1, k + 2, k + 3) if side in ("x0", "y1") else (k + 3, k + 2, k + 1, k))
        o.append(new("wall-" + side, v, f, wall))
    # x0 faces +x: its winding runs the other way round.
    for w in (o[0], o[1]):
        w.data.flip_normals()
    o[0].data.update(); o[1].data.update()
    o.append(new("floor", [(x0, y0, 0), (x1, y0, 0), (x1, y1, 0), (x0, y1, 0)], [(0, 1, 2, 3)], floor))
    o.append(new("ceiling", [(x0, y0, z1), (x1, y0, z1), (x1, y1, z1), (x0, y1, z1)], [(3, 2, 1, 0)], ceiling))
    want = [(1, 0, 0), (-1, 0, 0), (0, 1, 0), (0, -1, 0), (0, 0, 1), (0, 0, -1)]
    for w, n in zip(o, want):
        if w.data.polygons[0].normal.dot(Vector(n)) < 0:
            w.data.flip_normals()
    return o


CAT = (0.80, 4.10, 0.77)


def joints(at, yaw):
    """Where a cat's head and tail turn."""
    t = T(at) @ R(rad(yaw), 4, "Z")
    return [[round(v, 4) for v in t @ Vector(p)] for p in ((0, -0.05, 0.3), (0.05, 0.16, 0.03))]


def cat(at, yaw=0):
    """Sits, and minds the server. Its head and tail are parts 2 and 3."""
    fur = mat("#0f0b0c", rough=0.6, var=0.1, spec=0.4)
    t = T(at) @ R(rad(yaw), 4, "Z")
    k = 1.45
    B = lambda l: [(x, y, z, r * k, *s) for x, y, z, r, *s in l]
    body = blob(B([(0, 0.07, 0.10, 0.125, 0.9, 1.05, 0.85), (0, 0.02, 0.15, 0.115, 0.82, 0.85, 1.05), (0, -0.03, 0.215, 0.085, 0.86, 0.8, 1.15), (0, -0.045, 0.265, 0.062),
                   (-0.075, 0.03, 0.055, 0.075, 0.75, 1.3, 0.8), (0.075, 0.03, 0.055, 0.075, 0.75, 1.3, 0.8),
                   (-0.038, -0.085, 0.11, 0.04, 0.85, 0.9, 2.2), (0.038, -0.085, 0.11, 0.04, 0.85, 0.9, 2.2),
                   (-0.04, -0.112, 0.018, 0.036, 0.95, 1.4, 0.6), (0.04, -0.112, 0.018, 0.036, 0.95, 1.4, 0.6)]), fur, 0.011, "cat", t)
    ht = t @ T((0, -0.06, 0.32))
    head = blob(B([(0, 0, 0, 0.075, 1.08, 0.95, 0.94), (0, -0.05, -0.018, 0.034, 1.25, 0.8, 0.8), (-0.036, -0.02, -0.018, 0.045), (0.036, -0.02, -0.018, 0.045)]), fur, 0.009, "cat-head", ht)
    out = [head]
    for s in (-1, 1):
        e = spin([(0.034, -0.01), (0.027, 0.02), (0.012, 0.052), (0.002, 0.066), (0, 0.066)], (0, 0, 0), fur, 12, name="cat-ear")
        e.matrix_world = ht @ T((s * 0.043, 0.0, 0.05)) @ R(rad(s * 20), 4, "Y") @ R(rad(8), 4, "X") @ Matrix.Diagonal((1, 0.5, 1, 1))
        out.append(e)
        # Slits in green glass.
        q = ht @ T((s * 0.0295, -0.0665, 0.008)) @ R(rad(s * 16), 4, "Z")
        out.append(spin([(0, -0.006), (0.0095, -0.004), (0.0125, 0), (0.0095, 0.004), (0, 0.006)], (0, 0, 0), mat("#9dffdb", var=0, emit=0.9), 14, "Y", turn=q, name="cat-eye"))
        out.append(box((-0.0018, -0.0085, -0.0095), (0.0018, 0, 0.0095), mat("#0b0a0c", var=0), 0.0005, q))
    tag(out, part=2, keep=True, dens=1.3)
    tail = tag([tube([t @ Vector(p) for p in ((0.03, 0.17, 0.03), (0.1, 0.205, 0.026), (0.17, 0.17, 0.024), (0.19, 0.08, 0.024), (0.165, -0.01, 0.026), (0.18, -0.08, 0.036), (0.215, -0.1, 0.06))], 0.017, fur, name="cat-tail")], part=3, keep=True)
    return tag([body], dens=1.3, keep=True) + out + tail


def nas(at, bays=5):
    x, y, z = at
    case, bay, dark = mat("#2a3439", rough=0.35, var=0.03), mat("#43525a", rough=0.45, var=0.04), mat("#12181b", rough=0.6, var=0)
    w = 0.062 * bays + 0.03
    o = [box((x - w / 2, y - 0.13, z + 0.014), (x + w / 2, y + 0.13, z + 0.285), case, 0.014)]
    leds = []
    for i in range(bays):
        a = x - w / 2 + 0.016 + i * 0.062
        o += [box((a, y - 0.142, z + 0.05), (a + 0.057, y - 0.12, z + 0.265), bay, 0.005), box((a + 0.013, y - 0.146, z + 0.175), (a + 0.044, y - 0.14, z + 0.245), dark, 0.003),
              box((a + 0.013, y - 0.1445, z + 0.1), (a + 0.044, y - 0.14, z + 0.104), dark, 0.0005), box((a + 0.013, y - 0.1445, z + 0.116), (a + 0.044, y - 0.14, z + 0.12), dark, 0.0005)]
        leds.append((a + 0.0285, y - 0.146, z + 0.078))
    o += [cyl((x + s * (w / 2 - 0.04), y + q, z), 0.016, 0.016, dark) for s in (-1, 1) for q in (-0.09, 0.09)]
    return tag(o, dens=1.5), leds


def table_lamp(at, shade="#ff8a5e", watts=34, h=0.54):
    x, y, z = at
    o = [spin([(0, 0), (0.078, 0), (0.083, 0.012), (0.058, 0.03), (0.084, 0.09), (0.09, 0.15), (0.062, 0.215), (0.022, 0.25), (0.014, 0.27), (0.014, h - 0.2), (0, h - 0.2)], at, mat("#1f5f69", rough=0.22, var=0.05, spec=0.6), 40, round=2)]
    o.append(spin([(0.178, h - 0.235), (0.112, h), (0.110, h), (0.176, h - 0.235)], at, mat(shade, rough=0.85, var=0.03, through=0.6), 48, name="shade"))
    o.append(spin([(0, 0.0), (0.03, 0.02), (0.034, 0.045), (0.015, 0.075), (0, 0.078)], (x, y, z + h - 0.2), mat("#ffdf9e", var=0, emit=12), 16, name="bulb"))
    lamp((x, y, z + h - 0.09), watts, "#ffb469", 0.04)
    return tag(o, dens=1.2)


def plant(at, pot="#d9603f", n=16, h=0.8, seed=1, green="#3b7a52", r=0.16, wide=0.06):
    rnd = random.Random(seed)
    x, y, z = at
    o = [spin([(0, 0), (r * 0.68, 0), (r * 0.92, r * 1.55), (r, r * 1.6), (r, r * 1.85), (r * 0.88, r * 1.85), (r * 0.8, r * 1.5), (0, r * 1.45)], at, mat(pot, rough=0.55), 36)]
    m = mat(green, rough=0.4, var=0.3, scale=8, spec=0.4)
    for i in range(n):
        a, l = i * 2.4 + rnd.uniform(-0.3, 0.3), h * rnd.uniform(0.6, 1.05)
        lean, c, s = rnd.uniform(0.25, 1.0), 0, 0
        c, s, v, f, k = math.cos(a), math.sin(a), [], [], 9
        for q in range(k):
            t = q / (k - 1)
            out, up = lean * l * (0.15 * t + 0.55 * t * t), l * (t - 0.32 * lean * t ** 3)
            w = wide * math.sin(math.pi * min(1, 0.06 + 0.94 * t) ** 0.8) + 0.003
            v += [(x + c * out - s * w * e, y + s * out + c * w * e, z + r * 1.5 + up + abs(e) * 0.014 * math.sin(math.pi * t)) for e in (-1, 0, 1)]
        for q in range(k - 1):
            f += [(b, b + 1, b + 4, b + 3) for b in (q * 3, q * 3 + 1)]
        # Both sides, as a leaf is thin.
        o += [new("blade", v, f, m, smooth=True), new("blade", [(px, py, pz + 0.0015) for px, py, pz in v], [q[::-1] for q in f], m, smooth=True)]
    return o


def books(x, y, z, spec, depth=0.17):
    o = []
    for w, h, c in spec:
        o.append(box((x, y - depth, z), (x + w - 0.002, y, z + h), mat(c, rough=0.7), 0.004))
        o.append(box((x + 0.004, y - depth - 0.0006, z + h * 0.78), (x + w - 0.006, y - depth + 0.004, z + h * 0.84), mat(CREAM), 0))
        x += w
    return o


def evening(z0, z1):
    """The sky behind a window: a glow that goes from the first height to the second."""
    m = bpy.data.materials.new("evening")
    m.use_nodes = True
    n, l = m.node_tree.nodes, m.node_tree.links
    geo, sep, r, k, e = (n.new("ShaderNode" + x) for x in ("NewGeometry", "SeparateXYZ", "MapRange", "ValToRGB", "Emission"))
    r.inputs["From Min"].default_value, r.inputs["From Max"].default_value = z0, z1
    el = k.color_ramp.elements
    el[0].color, el[1].color = (*lin("#f3a17c"), 1), (*lin("#0d3a4a"), 1)
    for q, c in ((0.16, "#d9b79a"), (0.34, "#6fa9a8"), (0.6, "#246f80")):
        el.new(q).color = (*lin(c), 1)
    l.new(geo.outputs["Position"], sep.inputs[0]); l.new(sep.outputs["Z"], r.inputs[0]); l.new(r.outputs[0], k.inputs[0]); l.new(k.outputs[0], e.inputs[0])
    e.inputs[1].default_value = 0.5
    l.new(e.outputs[0], n["Material Output"].inputs[0])
    return m


def window(x0, x1, z0, z1, y):
    m = mat("#f3d9b8", rough=0.5, var=0.03)
    w, d, cx, cz = 0.055, 0.1, (x0 + x1) / 2, z0 + (z1 - z0) * 0.6
    o = [box((x0 - w, y - 0.03, z0), (x0, y + d, z1), m), box((x1, y - 0.03, z0), (x1 + w, y + d, z1), m), box((x0 - w - 0.01, y - 0.034, z1), (x1 + w + 0.01, y + d, z1 + w), m), box((x0 - w - 0.05, y - 0.12, z0 - 0.045), (x1 + w + 0.05, y + d, z0), m, 0.01),
         box((cx - 0.016, y + 0.03, z0), (cx + 0.016, y + 0.06, z1), m, 0.004), box((x0, y + 0.034, cz - 0.016), (x1, y + 0.056, cz + 0.016), m, 0.004)]
    X0, X1, Y = x0 - 1.6, x1 + 1.6, y + 1.6
    flat = lambda n, p, c, s=1.0: new(n, [(a, Y - dy, b) for a, dy, b in p], [tuple(range(len(p)))], c if not isinstance(c, str) else mat(c, var=0, emit=s, spec=0))
    o.append(flat("evening", [(X0, 0, 0.6), (X1, 0, 0.6), (X1, 0, 3.6), (X0, 0, 3.6)], evening(1.35, 2.75)))
    mx, mz = 0.84, 2.27
    o.append(flat("moon", [(mx + 0.1 * math.cos(a), 0.05, mz + 0.1 * math.sin(a)) for a in [i * math.pi / 18 for i in range(36)]], "#ffeec2", 1.1))
    X = lambda i: X1 - (X1 - X0) * i / 14
    far, close = (1.45, 1.5, 1.62, 1.58, 1.78, 1.68, 1.9, 1.74, 1.66, 1.82, 1.63, 1.7, 1.55, 1.5, 1.5), (1.28, 1.36, 1.44, 1.38, 1.5, 1.42, 1.38, 1.46, 1.4, 1.36, 1.5, 1.45, 1.4, 1.36, 1.3)
    for n, h, dy, c in (("far", far, 0.1, "#3d7f88"), ("close", close, 0.2, "#174956")):
        o.append(flat(n, [(X0, dy, 0.5), (X1, dy, 0.5)] + [(X(i), dy, q) for i, q in enumerate(h)], c, 0.42))
    rnd = random.Random(5)
    for _ in range(40):
        a, b = rnd.uniform(X0 + 1.1, X1 - 1.1), 1.24 + 0.16 * rnd.random() ** 1.6
        o.append(flat("light", [(a, 0.25, b), (a + 0.012, 0.25, b), (a + 0.012, 0.25, b + 0.012), (a, 0.25, b + 0.012)], "#ffc56b", 2.6))
    return tag(o[:6]) + tag(o[6:], dens=0.7)


def lock(at, name, kind):
    """A brass lock on the inner door, in its plane: x to the right, y up, z out of it. Its bolt is a part of its own."""
    brass, dark = mat("#e2a24a", rough=0.28, var=0.06, metal=0.75), mat("#1a2529", rough=0.45, var=0.03)
    face, line = (brass, dark) if kind == "curve" else (dark, mat(MINT, var=0, emit=1.6))
    n, r = 48, 0.092
    circle = lambda q: [(q * math.cos(i * 2 * math.pi / n), q * math.sin(i * 2 * math.pi / n)) for i in range(n)]
    o = [plate(circle(r), 0.022, brass, at, 0.006), plate(circle(r - 0.014), 0.025, face, at, 0.002)]
    if kind == "curve":  # y² = x³ + ax² + x, as Curve25519 looks over the reals
        i = np.linspace(0, 51, 400)
        x, y = -0.062 + 0.0021 * i, 0.36 * np.sqrt(9e-7 * i ** 3 - 5e-5 * i * i + 1.15e-3 * i)
        o.append(tube([at @ Vector((float(np.interp(abs(q), y, x)), q, 0.0255)) for q in np.linspace(-y[-1], y[-1], 27)], 0.0022, dark, 2))
    else:  # a lattice
        for i in range(-3, 4):
            for j in range(-3, 4):
                x, y = 0.022 * i + 0.009 * j, 0.0215 * j
                if math.hypot(x, y) < r - 0.022:
                    o.append(plate([(x + 0.0042 * math.cos(a), y + 0.0042 * math.sin(a)) for a in [k * math.pi / 5 for k in range(10)]], 0.0275, line, at, 0))
    key = [(0.011 * math.cos(a), 0.014 + 0.011 * math.sin(a)) for a in [rad(-50 + 280 * k / 14) for k in range(15)]] + [(-0.012, -0.026), (0.012, -0.026)]
    o.append(plate(key, 0.0285, mat("#07090a", var=0, rough=0.9), at, 0))
    t = at @ T((-0.215, 0, 0))
    o += [plate([(-0.085, -0.026), (0.085, -0.026), (0.085, 0.026), (-0.085, 0.026)], 0.008, mat("#f6dfbd", rough=0.4, var=0.03), t, 0.003), words(name, 0.029, mat(INK, var=0), t @ T((0, 0, 0.0085)), 0.001, FONT)]
    bolt = [box((0.075, -0.019, 0.002), (0.30, 0.019, 0.03), mat("#e2a24a", rough=0.25, var=0.05, metal=0.8), 0.006, at), spin([(0.012, 0), (0.012, 0.022), (0.009, 0.026), (0, 0.026)], (0, 0, 0), brass, 24, turn=at @ T((0.156, 0, 0.028)))]
    guides = [box((x, -0.032, 0), (x + 0.026, 0.032, 0.038), brass, 0.006, at) for x in (0.108, 0.176)] + [box((0.247, -0.034, 0.0), (0.315, 0.034, 0.042), brass, 0.006, at)]
    return o, bolt, guides


def inner_door():
    """The one in home's right wall. Seen from inside it hinges on the left, and opens away."""
    t = T((HX1, LOCK_Y + DW / 2, 0)) @ R(rad(-90), 4, "Z")  # x runs to the right along the wall, -y towards us
    paint = mat("#27626b", rough=0.4, var=0.08, scale=3, bump=0.1, bscale=20)
    band = mat("#1d4a53", rough=0.4, var=0.05)
    w, h = DW, DH
    o = [box((0.004, 0.02, 0.012), (w - 0.004, 0.09, h - 0.004), paint, 0.006, t)]
    for z in (0.1, 0.62, 1.66, 2.0):
        o.append(box((0.004, 0.006, z), (w - 0.004, 0.03, z + 0.09), band, 0.006, t))
        o += [spin([(0.014, 0), (0.012, 0.006), (0.006, 0.0095), (0, 0.0105)], (0, 0, 0), band, 12, turn=t @ T((x, 0.006, z + 0.045)) @ R(rad(90), 4, "X")) for x in (0.06, 0.28, 0.5, 0.72, 0.94)]
    face = t @ T((w * 0.62, 0.02, 0)) @ R(rad(90), 4, "X")
    a, b1, g1 = lock(face @ T((0, 1.42, 0)), "X25519", "curve")
    c, b2, g2 = lock(face @ T((0, 1.06, 0)), "ML-KEM-768", "lattice")
    # Two guides to a bolt go with the door (7), and what it slides into stays with the wall (8).
    return tag(o, part=4, dens=1.5) + tag(a + c, part=4, dens=2) + tag(b1, part=5, dens=1.6, keep=True) + tag(b2, part=6, dens=1.6, keep=True) + tag(g1[:2] + g2[:2], part=7, dens=2) + tag(g1[2:] + g2[2:], part=8, dens=1.6)


def frame_in_wall(t, m, w=0.095, d=0.03):
    h = DW / 2
    return [box((-h - w, -d, 0), (-h, 0.16, DH), m, 0.008, t), box((h, -d, 0), (h + w, 0.16, DH), m, 0.008, t), box((-h - w - 0.02, -d - 0.006, DH), (h + w + 0.02, 0.16, DH + w), m, 0.008, t)]


def home():
    plaster = mat("#edbd8d", rough=0.9, var=0.05, scale=1.3, bump=0.3, bscale=12)
    boards = mat("#8a4d2c", rough=0.4, var=0.3, scale=5, stretch=(9, 0.6, 1), spec=0.4)
    o = tag(shell(HX0, HX1, HY0, HY1, HZ, plaster, boards, mat("#f2cda3", rough=0.95, var=0.03),
              [("y0", -DW / 2, DW / 2, 0, DH), ("y1", 0.22, 1.12, 1.3, 2.14), ("x1", LOCK_Y - DW / 2, LOCK_Y + DW / 2, 0, DH)]), dens=0.8)
    trim, walnut = mat("#f3d9b8", rough=0.5, var=0.03), mat("#74402a", rough=0.42, var=0.22, scale=6, stretch=(1, 1, 9))
    o += [box((HX0, HY1 - 0.018, 0), (HX1, HY1, 0.11), trim, 0.004), box((HX0, HY0, 0), (HX0 + 0.018, HY1, 0.11), trim, 0.004), box((HX1 - 0.018, HY0, 0), (HX1, LOCK_Y - DW / 2 - 0.1, 0.11), trim, 0.004), box((HX1 - 0.018, LOCK_Y + DW / 2 + 0.1, 0), (HX1, HY1, 0.11), trim, 0.004)]
    o += window(0.22, 1.12, 1.3, 2.14, HY1)
    o += frame_in_wall(T((HX1, LOCK_Y, 0)) @ R(rad(-90), 4, "Z"), trim)
    # The sideboard, and what lives on it.
    x0, x1, y0, y1, z0, z1 = -0.42, 1.78, 3.9, 4.37, 0.17, 0.74
    o += [box((x0, y0, z0), (x1, y1, z1), walnut, 0.008), box((x0 - 0.02, y0 - 0.025, z1), (x1 + 0.02, y1, z1 + 0.03), walnut, 0.01)]
    for i in range(3):
        a = x0 + 0.02 + i * (x1 - x0 - 0.04) / 3
        b = a + (x1 - x0 - 0.04) / 3 - 0.012
        o += [box((a, y0 - 0.016, z0 + 0.02), (b, y0, z1 - 0.02), mat("#85492e", rough=0.4, var=0.25, scale=5, stretch=(1.2, 1, 8)), 0.007), spin([(0, 0), (0.007, 0), (0.007, 0.012), (0.015, 0.018), (0.012, 0.027), (0, 0.029)], (0, 0, 0), mat("#ffc36b", rough=0.3, var=0, metal=0.85), 16, turn=T(((a + b) / 2, y0 - 0.016, z1 - 0.1)) @ R(rad(90), 4, "X"))]
    o += [spin([(0, 0), (0.012, 0), (0.021, z0), (0, z0)], (x, y, 0), mat(INK, rough=0.5), 16) for x in (x0 + 0.12, x1 - 0.12) for y in (y0 + 0.07, y1 - 0.07)]
    top = z1 + 0.03
    box_, leds = nas((0.28, 4.14, top))
    o += box_
    o += sign("nas.rift", (0.28, HY1 - 0.004, 1.158), size=0.058)
    o += cat(CAT, 12)
    o += table_lamp((1.45, 4.13, top))
    o += books(-0.36, 4.33, top, [(0.036, 0.21, CORAL), (0.05, 0.245, TEAL), (0.03, 0.19, CREAM), (0.044, 0.225, MUSTARD), (0.055, 0.2, INK), (0.03, 0.23, "#b5432c")])
    # A cable from the box down behind the sideboard, and a print beside the lamp.
    o += [tube([(0.12, 4.29, top + 0.05), (0.09, 4.36, top + 0.03), (0.08, 4.385, top - 0.1)], 0.005, mat(INK, var=0))]
    o += [box((1.42, HY1 - 0.022, 1.52), (1.86, HY1, 2.1), mat("#3a251c", rough=0.5), 0.005), box((1.45, HY1 - 0.0235, 1.55), (1.83, HY1 - 0.02, 2.07), mat(CREAM, rough=0.8), 0)]
    o += [ring(0, 0, 0.1, 0.1, 0, mat(CORAL, rough=0.8), 40, "sun-print")]
    o[-1].matrix_world = T((1.64, HY1 - 0.0245, 1.86)) @ R(rad(90), 4, "X")
    o += [new("hill-print", [(1.45, HY1 - 0.0245, 1.55), (1.83, HY1 - 0.0245, 1.55), (1.83, HY1 - 0.0245, 1.67), (1.73, HY1 - 0.0245, 1.75), (1.62, HY1 - 0.0245, 1.68), (1.54, HY1 - 0.0245, 1.72), (1.45, HY1 - 0.0245, 1.66)], [tuple(range(7))], mat(TEAL, rough=0.8))]
    o += plant((2.16, 3.98, 0), n=16, h=0.8, seed=4, green="#5b9c62", r=0.15)
    # A small brass lamp over the inner door, for the locks.
    o += [tube([(HX1, LOCK_Y - 0.12, DH + 0.2), (HX1 - 0.22, LOCK_Y - 0.12, DH + 0.27), (HX1 - 0.34, LOCK_Y - 0.12, DH + 0.2)], 0.008, mat("#e2a24a", rough=0.3, var=0, metal=0.8)), spin([(0.012, 0.05), (0.03, 0.04), (0.075, -0.05), (0.073, -0.052), (0.028, 0.035)], (HX1 - 0.34, LOCK_Y - 0.12, DH + 0.16), mat("#e2a24a", rough=0.3, var=0, metal=0.8), 28)]
    panel((HX1 - 0.34, LOCK_Y - 0.12, DH + 0.11), (HX1 - 0.02, LOCK_Y - 0.14, 1.1), 0.1, 0.1, 16, "#ffd2a0", rad(100))
    # A rug.
    rug, pale = mat("#cf5236", rough=0.95, var=0.12, scale=9, bump=0.5, bscale=90), mat("#f4cb96", rough=0.95, var=0.1, scale=9, bump=0.5, bscale=90)
    o += [ring(0.35, 2.35, 1.2 * k, 0.95 * k, 0.012 + 0.002 * i, m, name="rug") for i, (k, m) in enumerate(((1, rug), (0.86, pale), (0.78, rug), (0.4, pale), (0.33, rug)))]
    # A paper lantern near the door, which throws the light on the sand.
    o += [spin([(0.03, 0.16)] + [(0.155 * math.sin(a), 0.16 * math.cos(a)) for a in [rad(12 + 156 * i / 14) for i in range(15)]] + [(0.03, -0.16)], (0, 1.25, 2.42), mat("#ffdcae", var=0.02, emit=0.8, rough=0.9, ghost=True), 32, name="lantern"), tube([(0, 1.25, 2.57), (0, 1.25, HZ)], 0.004, mat(INK, var=0))]
    lamp((0, 1.25, 2.42), 46, "#ffb878", 0.155)
    return o, leds


# ---- the server ------------------------------------------------------------------------------------------------------

GX0, GX1, GY0, GY1, GZ = HX1 + 0.16, 11.9, 0.55, 4.6, 2.9
BELT, BELT_Z, PARCELS, GAP = 1.6, 0.78, 7, 1.39  # where the belt runs, how high, and what's on it


RIDER, SUNNY = (GX0 + 0.3 + 2 * GAP, BELT - 0.01, BELT_Z + 0.162), (17.05, 4.72, 0.85)


def quad(a, b, c, d, m, name="quad"):
    return new(name, [a, b, c, d], [(0, 1, 2, 3)], m)


def rack(x, front, face, rnd):
    """0.62 wide from x. Its front is the plane y = front, and it faces `face` (1 is +y)."""
    frame, dark, grey, light = mat("#1c3b45", rough=0.4, var=0.03), mat("#0e1f26", rough=0.6, var=0), mat("#35525c", rough=0.45, var=0.05), mat("#54727b", rough=0.45, var=0.04)
    y = lambda d: front - face * d  # d is how deep behind the front
    o = [box((x, y(0), 0.04), (x + 0.03, y(0.5), 2.12), frame, 0.003, segs=1), box((x + 0.59, y(0), 0.04), (x + 0.62, y(0.5), 2.12), frame, 0.003, segs=1), box((x + 0.03, y(0), 2.07), (x + 0.59, y(0.5), 2.12), frame, 0), box((x + 0.03, y(0), 0.04), (x + 0.59, y(0.5), 0.12), frame, 0), box((x + 0.03, y(0.06), 0.12), (x + 0.59, y(0.5), 2.07), dark, 0)]
    leds, z = [], 0.125
    q = lambda x0, x1, z0, z1, d, m: quad(*(((x0, y(d), z0), (x1, y(d), z0), (x1, y(d), z1), (x0, y(d), z1)) if face < 0 else ((x1, y(d), z0), (x0, y(d), z0), (x0, y(d), z1), (x1, y(d), z1))), m)
    while z < 2.0:
        u = rnd.choice((1, 1, 2, 2, 2, 3, 4))
        h = 0.0445 * u
        if z + h > 2.066:
            break
        kind = rnd.random()
        if kind > 0.1:
            m = grey if rnd.random() < 0.7 else light
            o.append(box((x + 0.034, y(0.012), z + 0.003), (x + 0.586, y(0.09), z + h - 0.003), m, 0))
            if u > 1 and kind < 0.75:  # drives
                n = rnd.choice((4, 6))
                for i in range(n):
                    a = x + 0.06 + i * 0.4 / n
                    o.append(q(a, a + 0.4 / n - 0.012, z + 0.014, z + h - 0.014, 0.0112, dark))
                    if rnd.random() < 0.8:
                        leds.append((a + 0.012, y(0.004), z + 0.022, rnd.choice((0, 0, 0, 1))))
            elif kind < 0.9:  # a grille
                for i in range(3 * u):
                    b = z + 0.012 + i * (h - 0.02) / (3 * u)
                    o.append(q(x + 0.06, x + 0.44, b, b + 0.006, 0.0112, dark))
            else:  # a switch and its cables
                for i in range(8):
                    a = x + 0.07 + i * 0.05
                    o.append(q(a, a + 0.03, z + 0.012, z + 0.032, 0.0112, dark))
                    if rnd.random() < 0.75:
                        c, e, drop = mat(rnd.choice((CORAL, MUSTARD, "#e9e2cf", "#58c9ab", "#3f8fa0")), rough=0.5, var=0), a + 0.015, rnd.uniform(0.12, 0.3)
                        w = rnd.uniform(-0.05, 0.12)
                        o.append(tube([(e, y(0.0), z + 0.02), (e + w * 0.2, y(-0.035), z - 0.02), (e + w * 0.7, y(-0.045), max(0.1, z - drop)), (x + 0.6, y(-0.015), max(0.08, z - drop * 1.25))], 0.0048, c, 0, fine=3))
            for i in range(2):
                leds.append((x + 0.5 + i * 0.03, y(0.004), z + h / 2, rnd.choice((0, 0, 2, 1))))
        z += h
    return o, leds


def parcel(x, i):
    """A sealed one, on the belt. The seal has no key in it."""
    rnd = random.Random(i + 3)
    w, d, h = ((0.32, 0.26, 0.2), (0.26, 0.24, 0.26), (0.36, 0.28, 0.16), (0.24, 0.22, 0.18))[i % 4]
    t = T((x, BELT, BELT_Z + 0.002)) @ R(rad(rnd.uniform(-9, 9)), 4, "Z")
    card, tape = mat(("#d9a36a", "#cf9860", "#e0ae78")[i % 3], rough=0.85, var=0.06), mat("#7fd9bd", rough=0.4, var=0.02)
    o = [box((-w / 2, -d / 2, 0), (w / 2, d / 2, h), card, 0.006, t), box((-0.022, -d / 2 - 0.0012, -0.001), (0.022, d / 2 + 0.0012, h + 0.0012), tape, 0, t), box((-w / 2 - 0.0012, -0.022, -0.001), (w / 2 + 0.0012, 0.022, h + 0.0013), tape, 0, t)]
    o.append(box((w / 2 - 0.1, -d / 2 + 0.02, h), (w / 2 - 0.025, -d / 2 + 0.075, h + 0.0016), mat("#fbf3e6", var=0), 0, t))
    # The seal, on the side that faces the aisle and on the end that comes last.
    for q in (t @ T((0, d / 2 + 0.001, h * 0.52)) @ R(rad(180), 4, "Z") @ R(rad(90), 4, "X"), t @ T((-w / 2 - 0.001, 0, h * 0.52)) @ R(rad(-90), 4, "Z") @ R(rad(90), 4, "X")):
        n = 26
        o.append(plate([((0.044 + 0.003 * math.sin(k * 2.7 + i)) * math.cos(a), (0.044 + 0.003 * math.sin(k * 2.7 + i)) * math.sin(a)) for k, a in enumerate([j * 2 * math.pi / n for j in range(n)])], 0.007, mat("#d8452c", rough=0.3, var=0.04, spec=0.6), q, 0.0025))
        o.append(plate([(-0.013, -0.018), (0.013, -0.018), (0.013, 0.004), (-0.013, 0.004)], 0.0085, mat("#8f2413", rough=0.4, var=0), q, 0.001))
        o.append(tube([q @ Vector(p_) for p_ in ((-0.008, 0.004, 0.0078), (-0.008, 0.013, 0.0078), (0, 0.02, 0.0078), (0.008, 0.013, 0.0078), (0.008, 0.004, 0.0078))], 0.0025, mat("#8f2413", rough=0.4, var=0), 1))
    return tag(o, part=i + 1, dens=1.5, keep=True)


def exit_door(open_=0):
    """Hinged on the left as you come to it, and opening outwards. Part 8."""
    t = T((GX1, LOCK_Y + DW / 2, 0)) @ R(rad(-90), 4, "Z")
    if open_:
        t = t @ R(rad(open_), 4, "Z")
    paint, steel = mat("#e6ddca", rough=0.45, var=0.03), mat("#c9ccc6", rough=0.25, var=0.03, metal=0.7)
    o = [box((0.006, 0.02, 0.014), (DW - 0.006, 0.075, DH - 0.008), paint, 0.006, t)]
    o += [box((0.08, -0.05, 1.0), (DW - 0.08, -0.018, 1.055), mat("#d8452c", rough=0.35, var=0), 0.012, t), box((0.1, -0.03, 0.985), (0.17, 0.02, 1.07), steel, 0.006, t), box((DW - 0.17, -0.03, 0.985), (DW - 0.1, 0.02, 1.07), steel, 0.006, t)]
    o += [box((0.28, 0.014, 1.35), (DW - 0.28, 0.02, 1.83), steel, 0.003, t), box((0.31, 0.011, 1.38), (DW - 0.31, 0.016, 1.8), mat("#fff3d6", var=0, emit=1.5), 0, t), box((0.28, 0.075, 1.35), (DW - 0.28, 0.081, 1.83), steel, 0.003, t)]
    return tag(o, part=8, dens=1.2, keep=True)


def exit_sign(at):
    x, y, z = at
    green, white = mat("#0c8a5a", var=0, emit=0.55), mat("#eafff4", var=0, emit=1.6)
    o = [box((x - 0.05, y - 0.3, z - 0.1), (x, y + 0.3, z + 0.1), mat("#dfe6df", rough=0.5), 0.008), box((x - 0.053, y - 0.285, z - 0.086), (x - 0.045, y + 0.285, z + 0.086), green, 0.002)]
    t = T((x - 0.0535, y, z)) @ R(rad(-90), 4, "Z") @ R(rad(90), 4, "X")
    o.append(words("EXIT", 0.125, white, t @ T((-0.075, -0.003, 0)), 0.001, FONT))
    # Someone on their way out.
    put = t @ T((0.195, 0, 0))
    flat = lambda pts: plate(pts, 0.001, white, put, 0)
    o += [flat([(-0.055, -0.066), (0.055, -0.066), (0.055, 0.066), (-0.055, 0.066)]), plate([(0.016 * math.cos(a) + 0.006, 0.043 + 0.016 * math.sin(a)) for a in [i * math.pi / 9 for i in range(18)]], 0.002, green, put, 0)]
    o += [plate(p, 0.002, green, put, 0) for p in ([(-0.012, 0.022), (0.012, 0.022), (0.008, -0.018), (-0.014, -0.014)], [(-0.012, -0.012), (0.004, -0.016), (-0.024, -0.058), (-0.036, -0.052)], [(-0.004, -0.014), (0.01, -0.018), (0.03, -0.04), (0.018, -0.062), (0.007, -0.056), (0.014, -0.041)], [(0.01, 0.02), (0.008, 0.009), (0.032, -0.004), (0.037, 0.005)], [(-0.012, 0.02), (-0.004, 0.01), (-0.03, -0.008), (-0.038, 0.002)])]
    return tag(o, dens=1.6)


def hall():
    rnd = random.Random(11)
    wall, ceil, tile = mat("#2f5561", rough=0.8, var=0.05), mat("#17323b", rough=0.9, var=0.04), [mat(c, rough=0.3, var=0.06, scale=1.5, spec=0.5) for c in ("#486a72", "#4d7179", "#42626a")]
    o = shell(GX0, GX1, GY0, GY1, GZ, wall, mat("#0f2228", var=0), ceil, [("x0", LOCK_Y - DW / 2, LOCK_Y + DW / 2, 0, DH), ("x1", LOCK_Y - DW / 2, LOCK_Y + DW / 2, 0, DH)])
    tag(o, dens=0.7)
    tag(o[4:5], dens=0.1, keep=True)  # it shows between the tiles
    for i in range(16):
        for j in range(7):
            x, y = GX0 + i * 0.6, GY0 - 0.25 + j * 0.6
            o.append(quad((x + 0.004, y + 0.004, 0.004), (min(GX1, x + 0.596), y + 0.004, 0.004), (min(GX1, x + 0.596), y + 0.596, 0.004), (x + 0.004, y + 0.596, 0.004), rnd.choice(tile)))
    leds = []
    for i in range(13):
        x = GX0 + 0.42 + i * 0.66
        for front, face in ((GY1 - 0.72, -1), (GY0 + 0.52, 1)):
            a, b = rack(x, front, face, rnd)
            o += a
            leds += b
    # Trays with cables under the ceiling, and strips of light between them.
    steel = mat("#6d8a90", rough=0.4, var=0.05)
    for y in (GY0 + 0.5, GY1 - 0.55):
        o += [box((GX0, y - 0.15, 2.42), (GX1, y - 0.135, 2.5), steel, 0.002), box((GX0, y + 0.135, 2.42), (GX1, y + 0.15, 2.5), steel, 0.002)]
        for k, c in enumerate((CORAL, "#58c9ab", MUSTARD, "#e9e2cf", "#3f8fa0", "#2a4d58")):
            o.append(tube([(GX0 + s * 1.5, y - 0.1 + k * 0.038 + rnd.uniform(-0.012, 0.012), 2.445 + rnd.uniform(0, 0.02)) for s in range(7)], 0.013, mat(c, rough=0.5, var=0), 1, fine=2))
    for i in range(6):
        x = GX0 + 0.55 + i * 1.5
        o += [box((x, LOCK_Y - 0.24, GZ - 0.05), (x + 1.0, LOCK_Y - 0.04, GZ), mat("#dff7ee", var=0, emit=9), 0.004), box((x - 0.02, LOCK_Y - 0.26, GZ - 0.02), (x + 1.02, LOCK_Y - 0.02, GZ), steel, 0.003)]
        panel((x + 0.5, LOCK_Y - 0.14, GZ - 0.06), (x + 0.5, LOCK_Y - 0.14, 0), 1.0, 0.2, 13, "#d8f5ea")
    # The belt.
    rail, rubber = mat("#c7cfc9", rough=0.3, var=0.04, metal=0.5), mat("#1b2a30", rough=0.75, var=0.05)
    x0, x1 = GX0, GX1
    o += [box((x0, BELT - 0.2, BELT_Z - 0.05), (x1, BELT + 0.2, BELT_Z), rubber, 0.004), box((x0, BELT + 0.2, BELT_Z - 0.09), (x1, BELT + 0.235, BELT_Z + 0.03), rail, 0.006), box((x0, BELT - 0.235, BELT_Z - 0.09), (x1, BELT - 0.2, BELT_Z + 0.03), rail, 0.006)]
    for i in range(7):
        x = x0 + 0.7 + i * 1.35
        o += [box((x, BELT + s * 0.2 - 0.02, 0), (x + 0.04, BELT + s * 0.2 + 0.02, BELT_Z - 0.09), rail, 0.004) for s in (-1, 1)] + [box((x + 0.005, BELT - 0.2, 0.2), (x + 0.035, BELT + 0.2, 0.23), rail, 0.003)]
    # It comes out of one wall and leaves through the other.
    black = mat("#050b0d", var=0, rough=1)
    for x, s in ((GX0, 1), (GX1, -1)):
        o += [box((x + s * 0.001, BELT - 0.27, BELT_Z), (x + s * 0.004, BELT + 0.27, BELT_Z + 0.42), black, 0), box((x, BELT - 0.31, BELT_Z), (x + s * 0.03, BELT - 0.27, BELT_Z + 0.46), rail, 0.004), box((x, BELT + 0.27, BELT_Z), (x + s * 0.03, BELT + 0.31, BELT_Z + 0.46), rail, 0.004), box((x, BELT - 0.27, BELT_Z + 0.42), (x + s * 0.03, BELT + 0.27, BELT_Z + 0.46), rail, 0.004)]
    # What reads the addresses, and can't read more.
    x = 6.3
    arch = mat("#e6ddca", rough=0.4, var=0.03)
    o += [box((x - 0.07, BELT - 0.33, 0), (x + 0.07, BELT - 0.25, 1.42), arch, 0.012), box((x - 0.07, BELT + 0.25, 0), (x + 0.07, BELT + 0.33, 1.42), arch, 0.012), box((x - 0.07, BELT - 0.33, 1.42), (x + 0.07, BELT + 0.33, 1.56), arch, 0.014), box((x - 0.075, BELT - 0.24, 1.415), (x + 0.075, BELT + 0.24, 1.422), mat(MINT, var=0, emit=5), 0)]
    o += sign("sealed packets only", (x - 0.071, BELT, 1.49), R(rad(-90), 4, "Z"), size=0.034)
    parcels = [parcel(GX0 + 0.3 + i * GAP, i) for i in range(PARCELS)]
    o += [q for p_ in parcels for q in p_]
    # It got here before you, and it's riding on the second one.
    rider = cat(RIDER, -100)
    for c in rider:
        c["part"] = 3 if c["part"] != 2 else 9
    o += rider
    o += frame_in_wall(T((GX1, LOCK_Y, 0)) @ R(rad(-90), 4, "Z"), mat("#c9ccc6", rough=0.4, var=0.03))
    o += exit_sign((GX1 - 0.001, LOCK_Y, DH + 0.28)) + exit_door()
    # Daylight around the door.
    day = mat("#ffe9c4", var=0, emit=7)
    box((GX1 + 0.1, LOCK_Y - DW / 2, 0), (GX1 + 0.12, LOCK_Y + DW / 2, DH), day, 0)  # only its light is kept
    return o, leds


# ---- out through the exit --------------------------------------------------------------------------------------------

SEA = -30


def bush(at, size, n, colors, leaf=0.05, seed=1, out=0.35):
    """Leaves or petals, scattered over a lump."""
    rnd = random.Random(seed)
    v, f = {c: [] for c in colors}, {c: [] for c in colors}
    for _ in range(n):
        d = Vector((rnd.gauss(0, 1), rnd.gauss(0, 1), rnd.gauss(0, 1))).normalized()
        r = (0.62 + 0.38 * rnd.random() ** 0.5) * (1 + 0.16 * noise.noise(d * 2.6 + Vector((seed, 0, 0))))
        p = Vector(at) + Vector((d.x * size[0], d.y * size[1], d.z * size[2])) * r
        q = (d + Vector((rnd.uniform(-1, 1), rnd.uniform(-1, 1), rnd.uniform(-0.4, 1))) * out * 2).normalized()
        a = q.orthogonal().normalized()
        a.rotate(Matrix.Rotation(rnd.uniform(0, 6.28), 3, q))
        b, s, c = q.cross(a), leaf * rnd.uniform(0.7, 1.3), rnd.choice(colors)
        k = len(v[c])
        v[c] += [p - a * s, p - b * s * 0.55 + q * s * 0.15, p + a * s, p + b * s * 0.55 + q * s * 0.15]
        f[c].append((k, k + 1, k + 2, k + 3))
    return [new("bush", v[c], f[c], mat(c, rough=0.6, var=0.12, scale=9)) for c in colors if v[c]]


def chair(at, yaw, color="#2f7f9c"):
    t = T(at) @ R(rad(yaw), 4, "Z")
    m = mat(color, rough=0.35, var=0.04)
    w = lambda *p: tube([t @ Vector(q) for q in p], 0.0105, m, 2)
    o = [spin([(0, 0.445), (0.19, 0.445), (0.198, 0.452), (0.198, 0.462), (0.19, 0.47), (0, 0.466)], (0, 0, 0), m, 28, turn=t)]
    o += [w((s * 0.13, 0.13, 0.45), (s * 0.165, 0.18, 0)) for s in (-1, 1)]
    o += [w((-0.17, -0.2, 0), (-0.15, -0.165, 0.45), (-0.155, -0.2, 0.72), (-0.1, -0.225, 0.86), (0, -0.232, 0.895), (0.1, -0.225, 0.86), (0.155, -0.2, 0.72), (0.15, -0.165, 0.45), (0.17, -0.2, 0))]
    o += [w((-0.07, -0.17, 0.46), (-0.05, -0.2, 0.65), (0, -0.226, 0.78), (0.05, -0.2, 0.65), (0.07, -0.17, 0.46))]
    return o


def laptop(at, yaw):
    t = T(at) @ R(rad(yaw), 4, "Z")
    case = mat("#c9cfd1", rough=0.3, var=0.02, metal=0.5)
    o = [box((-0.15, -0.105, 0), (0.15, 0.105, 0.013), case, 0.005, t), box((-0.13, -0.02, 0.013), (0.13, 0.085, 0.0142), mat("#22333a", var=0), 0, t), box((-0.045, -0.092, 0.013), (0.045, -0.032, 0.0138), mat("#aeb6b9", var=0), 0, t)]
    s = t @ T((0, 0.105, 0.012)) @ R(rad(-17), 4, "X")
    o += [box((-0.15, 0, 0), (0.15, 0.007, 0.2), case, 0.004, s), box((-0.143, -0.0012, 0.008), (0.143, 0.0005, 0.193), mat("#0f3039", var=0, emit=0.4), 0, s)]
    rnd = random.Random(2)
    for i in range(7):
        o.append(box((-0.128, -0.002, 0.168 - i * 0.021), (-0.128 + rnd.uniform(0.07, 0.22), -0.0013, 0.176 - i * 0.021), mat(("#7fe0c2", "#ffd08a", "#e8f2ee")[i % 3], var=0, emit=0.9), 0, s))
    return o


def terrace():
    rnd = random.Random(8)
    white, pale, clay, blue = mat("#fdf4e4", rough=0.9, var=0.03, scale=1.2, bump=0.25, bscale=10), mat("#f7e3c6", rough=0.9, var=0.04, scale=1.2, bump=0.25, bscale=10), mat("#d8704a", rough=0.8, var=0.14, scale=4), mat("#2b7fa8", rough=0.45, var=0.05)
    o = []
    tiles = [mat(c, rough=0.75, var=0.06, scale=2, bump=0.15, bscale=14) for c in ("#edd3ae", "#e6c79f", "#f1dcbd", "#e3bf96")]
    a = 0.62
    for i in range(9):
        for j in range(20):
            x, y = GX1 + 0.12 + i * a, -2.6 + j * a
            if x < 16.95:
                o.append(quad((x + 0.005, y + 0.005, 0), (min(x + a - 0.005, 17), y + 0.005, 0), (min(x + a - 0.005, 17), y + a - 0.005, 0), (x + 0.005, y + a - 0.005, 0), rnd.choice(tiles)))
    o += tag([quad((GX1, -3, -0.006), (17, -3, -0.006), (17, 10, -0.006), (GX1, 10, -0.006), mat("#b08c66", var=0, emit=0.5))], dens=0.12, keep=True)
    # A low wall at the edge.
    X = 16.95
    o += [box((X, -2.6, -0.4), (X + 0.26, 9.8, 0.78), white, 0.02), box((X - 0.05, -2.6, 0.78), (X + 0.31, 9.8, 0.85), clay, 0.018)]
    # The neighbour's house, down the slope.
    hx, hy = 18.3, 0.9
    o += [box((hx, hy - 6, -8), (hx + 5, hy, 3.35), pale, 0.03), box((hx - 0.1, hy - 6, 3.35), (hx + 5, hy + 0.1, 3.47), white, 0.02)]
    for i in range(18):
        o.append(spin([(0.0, 0), (0.095, 0), (0.095, 0.55), (0, 0.55)], (hx - 0.2, hy - 0.05 - i * 0.2, 3.5), clay, 14, "X"))
    wz, wy = 1.35, hy - 1.75
    o += [box((hx - 0.02, wy - 0.42, wz), (hx + 0.12, wy + 0.42, wz + 1.25), mat("#173a48", rough=0.2, var=0.03), 0), box((hx - 0.07, wy - 0.5, wz - 0.1), (hx + 0.02, wy + 0.5, wz), white, 0.012)]
    for s in (-1, 1):
        y0 = wy + s * 0.45
        o += [box((hx - 0.06, y0, wz), (hx - 0.02, y0 + s * 0.42, wz + 1.25), blue, 0.006)]
        o += [box((hx - 0.075, y0 + s * 0.05, wz + 0.09 + k * 0.095), (hx - 0.055, y0 + s * 0.37, wz + 0.15 + k * 0.095), blue, 0.005, segs=1) for k in range(12)]
    pink = ("#e2447f", "#ec6a97", "#d03370")
    green = ("#4d8b4a", "#3c7643", "#6aa556")
    o += bush((hx - 0.1, hy - 0.1, 2.9), (0.45, 0.8, 0.75), 900, pink + green[:1], 0.055, 3) + bush((hx - 0.16, hy + 0.05, 1.75), (0.34, 0.5, 1.0), 700, pink + green, 0.055, 4)
    # A table for two, in the shade.
    tx, ty = 15.35, 2.05
    stripes = [mat("#ec5f41", rough=0.8, var=0.03, through=0.35), mat("#fff3df", rough=0.8, var=0.03, through=0.35)]
    n, top, rim, rz = 12, 2.72, 1.12, 2.28
    for i in range(n):
        v, f, seg, rows = [], [], 4, 5
        for r in range(rows + 1):
            u = r / rows
            for k in range(seg + 1):
                b = (i + k / seg) * 2 * math.pi / n
                sag = 0.045 * math.sin(math.pi * k / seg) * u
                rr = rim * u * (1 - 0.02 * math.sin(math.pi * k / seg) * u)
                v.append((tx + rr * math.cos(b), ty + rr * math.sin(b), top - (top - rz) * (0.72 * u + 0.28 * u * u) - sag))
        for r in range(rows):
            for k in range(seg):
                q = r * (seg + 1) + k
                f.append((q, q + seg + 1, q + seg + 2, q + 1))
        o += [new("parasol", v, f, stripes[i % 2], smooth=True), new("parasol", [(x, y, z - 0.003) for x, y, z in v], [q[::-1] for q in f], stripes[i % 2], smooth=True)]
    wood = mat("#c08a55", rough=0.5, var=0.12, stretch=(1, 1, 8))
    o += [cyl((tx, ty, 0), 0.022, top + 0.02, wood, segs=16), spin([(0, 0), (0.03, 0.0), (0.018, 0.05), (0, 0.06)], (tx, ty, top + 0.01), wood, 16)]
    o += [spin([(0.03, 0.70), (0.37, 0.70), (0.38, 0.707), (0.38, 0.722), (0.37, 0.73), (0.03, 0.73)], (tx, ty, 0), mat("#fff6e6", rough=0.35, var=0.03), 48), spin([(0.03, 0), (0.24, 0.0), (0.22, 0.03), (0.04, 0.06), (0.032, 0.12), (0.032, 0.7)], (tx, ty, 0), blue, 28)]
    o += chair((tx - 0.62, ty + 0.28, 0), 65 + 180) + chair((tx + 0.35, ty + 0.62, 0), -30 + 180)
    o += laptop((tx - 0.13, ty + 0.06, 0.73), -52)
    o += [spin([(0, 0), (0.028, 0), (0.036, 0.075), (0.034, 0.078), (0.027, 0.006), (0, 0.006)], (tx + 0.14, ty + 0.17, 0.73), mat("#fdf6ea", rough=0.25, var=0), 24), spin([(0, 0.06), (0.0325, 0.06)], (tx + 0.14, ty + 0.17, 0.73), mat("#5a3018", rough=0.2, var=0), 24), spin([(0, 0), (0.05, 0), (0.062, 0.008), (0, 0.004)], (tx + 0.14, ty + 0.17, 0.7305), mat("#fdf6ea", rough=0.25, var=0), 28)]
    # A lemon tree in a pot, and the plate of this device on the wall.
    lx, ly = 16.25, 3.62
    o += [spin([(0, 0), (0.2, 0), (0.255, 0.4), (0.285, 0.41), (0.285, 0.47), (0.24, 0.47), (0.23, 0.42), (0, 0.42)], (lx, ly, 0), clay, 36), tube([(lx, ly, 0.4), (lx + 0.02, ly - 0.01, 0.8), (lx - 0.01, ly + 0.01, 1.2)], 0.022, wood)]
    o += bush((lx, ly, 1.42), (0.4, 0.4, 0.38), 900, ("#4f8f47", "#3f7b40", "#75ad55"), 0.055, 6)
    o += [blob([(lx + a_, ly + b_, 1.42 + c_, 0.075, 0.85, 0.85, 1.1)], mat("#ffd23f", rough=0.45, var=0.04), 0.02, "lemon") for a_, b_, c_ in ((-0.36, 0.1, -0.08), (-0.3, -0.22, 0.12), (-0.18, 0.32, -0.16), (-0.33, -0.05, 0.26), (-0.12, -0.36, -0.12), (-0.38, 0.02, 0.08))]
    o += sign("lisbon.rift", (X - 0.005, 3.04, 0.46), R(rad(-90), 4, "Z"), size=0.088)
    # It's warm on the wall.
    o += cat(SUNNY, -72)
    # The bay: a headland with a village, and mountains behind.
    def hill(cx, cy, h, wx, wy, m, seed, n=36):
        g = lambda x, y: max(SEA, SEA + h * math.exp(-((x - cx) / wx) ** 2 - ((y - cy) / wy) ** 2) * (1 + 0.3 * wave(x * 0.021, y * 0.021, seed)) - 2.5)
        v = [(cx + (i / (n - 1) - 0.5) * wx * 4.2, cy + (j / (n - 1) - 0.5) * wy * 4.2) for i in range(n) for j in range(n)]
        z = [g(x, y) for x, y in v]
        f = [q for i in range(n - 1) for j in range(n - 1) for q in [(i * n + j, (i + 1) * n + j, (i + 1) * n + j + 1, i * n + j + 1)] if max(z[k] for k in q) > SEA]
        return new("hill", [(x, y, h) for (x, y), h in zip(v, z)], f, m, smooth=True), g
    near, g = hill(205, -48, 44, 52, 74, mat("#7fae7c", rough=1, var=0.25, scale=0.06), seed=3)
    far, _ = hill(620, 90, 78, 130, 260, mat("#8fc0bd", rough=1, var=0.05, scale=0.02), seed=5)
    o += tag([near, far], dens=1.3, keep=True)
    for _ in range(150):
        x, y = 205 - rnd.uniform(28, 82), -48 + rnd.gauss(8, 34)
        z = g(x, y)
        if SEA + 0.5 < z < SEA + 27:
            w, d, h = rnd.uniform(3.4, 6), rnd.uniform(3.4, 7), rnd.uniform(3, 6.5)
            o += tag([box((x - w / 2, y - d / 2, z - 3), (x + w / 2, y + d / 2, z + h), mat(rnd.choice(("#fff4e2", "#fff4e2", "#f8dcc0", "#ffe9cf")), rough=1, var=0), 0), box((x - w / 2 - 0.3, y - d / 2 - 0.3, z + h), (x + w / 2 + 0.3, y + d / 2 + 0.3, z + h + 0.8), mat(rnd.choice(("#d97950", "#cc6843")), rough=1, var=0), 0)], dens=1.6)
    sail = mat("#fffaf0", rough=0.9, var=0, through=0.4)
    for x, y, k in ((150, 62, 1.0), (260, 24, 1.1), (118, 22, 0.8)):
        q = lambda dy, dz: (x, y + dy * k, SEA + dz * k)
        o += tag([new("sail", [q(0.3, 1.6), q(-5.2, 1.8), q(0.1, 13)], [(0, 1, 2)], sail), new("sail", [q(3.8, 1.6), q(0.7, 1.7), q(0.5, 11)], [(0, 1, 2)], sail), new("hull", [q(-5.6, 1.4), q(4.4, 1.4), q(3.2, 0), q(-4.8, 0)], [(3, 2, 1, 0)], mat("#e2553a", rough=0.6, var=0))], dens=2, keep=True)
        o[-1].data.flip_normals() if o[-1].data.polygons[0].normal.x > 0 else None
        for w in o[-3:-1]:
            if w.data.polygons[0].normal.x > 0:
                w.data.flip_normals()
    return o


# ---- every door at once ----------------------------------------------------------------------------------------------

DOORS = [(8.5, 6, 14), (-9, 21, -24), (25, 27, 30), (6, 44, -6), (-27, 52, -34), (37, 66, 28), (-6, 88, 8), (22, 112, 12), (-44, 104, -20)]  # x, y, and how it's turned
BIG = 1.9


def dunes(x, y):
    w = wave(x * 0.016 + 9, y * 0.016, 1.3) * 1.35 + wave(x * 0.045, y * 0.04, 6.2) * 0.25
    s = ((x * 0.9 + y * 0.35) / 24 + w) % 1
    h = smooth(0, 0.72, s) ** 1.25 if s < 0.72 else 1 - smooth(0.72, 1, s) ** 0.9
    z = h * 4.2 * (0.75 + 0.7 * wave(x * 0.012, y * 0.012, 3)) + (2 + 12 * wave(x * 0.006, y * 0.006, 8)) * smooth(130, 420, y)
    for a, b, _ in DOORS:
        k = smooth(1.6 * BIG, 6 * BIG, math.hypot(x - a, y - b))
        z = z * k + dunes_at(a, b) * (1 - k)
    return z


HEIGHTS = {}


def dunes_at(a, b):
    if (a, b) not in HEIGHTS:
        HEIGHTS[a, b] = 1.6 + 1.2 * noise.noise((a * 0.05, b * 0.05, 4))
    return HEIGHTS[a, b]


def many():
    o, tops = [], []
    glow = mat("#ffab52", var=0, emit=1.7)
    for i, (a, b, yaw) in enumerate(DOORS):
        t = T((a, b, dunes_at(a, b))) @ R(rad(yaw), 4, "Z") @ Matrix.Scale(BIG, 4)
        o += tag(door_frame(t) + leaf(t @ T((-DW / 2, -0.09, 0.035)) @ R(rad(-104 + 9 * (i % 3)), 4, "Z"), paint=("#1f4550", "#a83f2a", "#2b6f86", "#c98b2f")[i % 4]), dens=2.2 if i < 3 else 1.5)
        o += tag([box((-DW / 2, 0.1, 0.03), (DW / 2, 0.14, DH), glow, 0, t)], dens=0.6)
        at, to = t @ Vector((0, 0.05, 1.5)), t @ Vector((0, -2.4, 0))
        panel(at, to, 0.95 * BIG, 1.5 * BIG, 1500, "#ff9d4d", rad(120))
        tops.append([round(x, 3) for x in t @ Vector((0, 0.03, DH + 0.2))])
    return o, tops


# ---- pictures further down the page ----------------------------------------------------------------------------------


def lit_door(paint, open_=126):
    """A door with nothing but light behind it."""
    o = door_frame() + leaf(T((-DW / 2, -0.09, 0.035)) @ R(rad(-open_), 4, "Z"), paint=paint) + [box((-DW / 2, 0.1, 0.03), (DW / 2, 0.14, DH), mat("#ffb765", var=0, emit=2.2), 0)]
    panel((0, 0.05, 1.3), (0, -2.4, 0), 0.9, 1.6, 90, "#ffa04e", rad(130))
    return o


def on_a_cloud():
    rnd = random.Random(4)
    puffs = [(0, 0.1, -0.62, 1.0), (-0.9, 0, -0.55, 0.85), (0.95, 0.05, -0.6, 0.85), (-1.75, 0.15, -0.62, 0.66), (1.85, 0.1, -0.7, 0.62), (0.1, -0.75, -0.72, 0.8), (-0.8, -0.65, -0.72, 0.62), (0.95, -0.7, -0.76, 0.62)]
    puffs += [(x + rnd.uniform(-0.1, 0.1), y, z, r) for x, y, z, r in ((-1.15, 0.45, -0.02, 0.46), (-0.95, 0.75, 0.3, 0.36), (1.2, 0.5, 0.02, 0.44), (1.62, 0.2, -0.22, 0.4), (-1.7, 0.1, -0.2, 0.42), (-2.3, 0, -0.62, 0.38), (2.4, 0.05, -0.72, 0.36), (0.75, -1.05, -0.5, 0.36), (-0.35, -1.25, -0.72, 0.42), (1.5, -0.5, -0.5, 0.42), (-1.45, -0.55, -0.55, 0.42))]
    lit_door("#d9553a")
    blob([(x, y, z, r * 1.5) for x, y, z, r in puffs], mat("#fff3ea", rough=1, var=0), 0.032, "cloud")
    cat((0.86, -0.42, -0.02), -28)
    for o in parcel(-0.24, 1) + parcel(0.1, 3):
        o.matrix_world = T((0, -0.9 - BELT, -0.07 - BELT_Z)) @ o.matrix_world


def at_home():
    wall, roof, white = mat("#fbead0", rough=0.9, var=0.03, bump=0.2, bscale=12), [mat(c, rough=0.8, var=0.08) for c in ("#d8704a", "#cf6543", "#df7c55")], mat("#fff6e6", rough=0.6, var=0)
    grass = mat("#8cb56a", rough=1, var=0.16, scale=3, bump=0.5, bscale=60)
    spin([(0, -0.5), (1.6, -0.46), (2.5, -0.26), (2.86, -0.06), (2.88, 0), (2.8, 0.035), (0, 0.04)], (0, 0.7, -0.02), grass, 96, round=2)
    for x, y, r in ((0.02, -0.95, 0.26), (0.2, -1.42, 0.22), (0.05, -1.82, 0.18)):
        spin([(0, 0), (r, 0), (r, 0.02), (r - 0.02, 0.035), (0, 0.035)], (x, y, 0.01), mat("#d9cdb6", rough=0.9, var=0.06), 28)
    lit_door("#1a6f7b")
    x0, x1, y0, y1, h, peak = -1.65, 1.65, 0.0, 2.3, 2.42, 3.75
    for a, b in (((x0, y0, 0), (-0.6, y0 + 0.16, h)), ((0.6, y0, 0), (x1, y0 + 0.16, h)), ((-0.6, y0, DH + 0.1), (0.6, y0 + 0.16, h)), ((x0, y0 + 0.16, 0), (x0 + 0.16, y1, h)), ((x1 - 0.16, y0 + 0.16, 0), (x1, y1, h))):
        box(a, b, wall, 0.004)
    new("gable", [(x0, y0, h), (x1, y0, h), (0, y0, peak), (x0, y1, h), (x1, y1, h), (0, y1, peak)], [(0, 1, 2), (5, 4, 3), (0, 3, 4, 1)], wall)
    for s in (-1, 1):  # shingles, row over row
        run, rise = x1 + 0.28, peak - h + 0.28 * (peak - h) / x1
        slope, rows = math.atan2(peak - h, x1), 7
        for i in range(rows):
            for j in range(9):
                w = (y1 - y0 + 0.5) / 9
                t = T((s * run * (1 - i / rows), y0 - 0.25 + (j + 0.5 * (i % 2)) * w - 0.12 * (i % 2), h - 0.28 * (peak - h) / x1 + rise * i / rows)) @ R(s * slope, 4, "Y")
                box((-s * 0.02, 0.004, 0.02 + 0.012), (-s * (run / rows / math.cos(slope) + 0.07), w - 0.004, 0.075), roof[(i * 5 + j * 3) % 3], 0.012, t)
    box((-0.09, y0 - 0.26, peak + 0.02), (0.09, y1 + 0.27, peak + 0.12), roof[1], 0.03)
    box((0.82, 1.2, 2.8), (1.16, 1.54, 3.95), wall, 0.01); box((0.78, 1.16, 3.95), (1.2, 1.58, 4.04), roof[1], 0.01)
    # A window, with what's on in the house, and a round one with the server's lights.
    wx, wz, w, k = 1.12, 1.25, 0.24, 0.34
    box((wx - w, y0 - 0.012, wz - k), (wx + w, y0, wz + k), mat("#ffc779", var=0, emit=1.5), 0)
    for a, b in (((wx - w - 0.05, wz - k - 0.05), (wx + w + 0.05, wz - k)), ((wx - w - 0.05, wz + k), (wx + w + 0.05, wz + k + 0.05)), ((wx - w - 0.05, wz - k), (wx - w, wz + k)), ((wx + w, wz - k), (wx + w + 0.05, wz + k)), ((wx - 0.012, wz - k), (wx + 0.012, wz + k)), ((wx - w, wz + 0.05), (wx + w, wz + 0.075))):
        box((a[0], y0 - 0.05, a[1]), (b[0], y0 + 0.01, b[1]), white, 0.004)
    box((wx - w - 0.08, y0 - 0.14, wz - k - 0.09), (wx + w + 0.08, y0, wz - k - 0.05), white, 0.006)
    ring_ = lambda r, d, m: spin([(0, 0), (r, 0), (r, d), (0, d)], (0, y0, 3.02), m, 40, "X", turn=R(rad(-90), 4, "Z"))
    ring_(0.27, 0.05, white); ring_(0.21, 0.056, mat("#102a33", var=0, rough=0.3))
    for i in range(3):
        for j in range(3 if i == 1 else 2):
            x, z = (j - (1 if i == 1 else 0.5)) * 0.1, 3.02 + (i - 1) * 0.09
            box((x - 0.03, y0 - 0.062, z - 0.008), (x + 0.03, y0 - 0.056, z + 0.008), mat(MINT, var=0, emit=3), 0)
    sign("vpn.example.com", (0, y0 - 0.001, 2.52), size=0.092)
    bush((-1.28, -0.28, 0.42), (0.4, 0.34, 0.46), 1100, ("#4f8f47", "#3f7b40", "#75ad55"), 0.06, 6)
    bush((1.42, -0.24, 0.2), (0.34, 0.26, 0.24), 420, ("#e2447f", "#ec6a97", "#4d8b4a", "#6aa556"), 0.055, 8)
    cat((0.02, 0.9, peak + 0.1), 24)


def good_night():
    """The first door again, shut. Someone isn't done yet."""
    o = door_frame() + leaf(T((-DW / 2, -0.045, 0.035)))
    box((-0.4, -0.9, -0.02), (0.4, -0.46, 0.022), mat("#b0753f", rough=1, var=0.2, scale=30, bump=0.8, bscale=160), 0.012)
    words("come in", 0.19, mat("#4a2413", rough=1, var=0.1, scale=60), T((0, -0.685, 0.0225)), 0.001, FONT)
    boot((0.72, -0.66, 0.0), 200); boot((0.90, -0.60, 0.0), 172, 0)
    sign("riftdoor", (0, -0.1105, DH + 0.056), size=0.044)
    warm = mat("#ffb25c", var=0, emit=26)
    box((-0.488, -0.02, 0.03), (0.488, 0.0, 0.037), warm, 0)  # what the leaf lets through
    box((-0.5, -0.02, DH - 0.012), (0.5, 0.0, DH - 0.007), warm, 0); box((0.489, -0.02, 0.04), (0.494, 0.0, DH - 0.01), warm, 0)
    panel((0, -0.02, 0.05), (0, -1.5, -0.1), 0.95, 0.03, 5, "#ff9d4d")
    cat((-0.14, -0.7, 0.022), -8)
    return o
