"""Bakes the places into docs/scene, from where the website draws them. It takes six minutes on a Mac's GPU:
pip install bpy pillow fonttools brotli && python art/build.py [place ...] [--draft], and then art/pictures.mjs"""
import os, sys, tempfile, time
from fontTools.ttLib import TTFont
from fontTools.varLib.instancer import instantiateVariableFont
import kit
import places as P
from kit import *
from places import DW, R, T, rad

draft = "--draft" in sys.argv
SIZE = 1024 if draft else 2048
DOCS = os.path.join(os.path.dirname(os.path.abspath(__file__)), "../docs")
OUT = DOCS + "/scene"
which = [a for a in sys.argv[1:] if a != "--draft"] or ["outside", "home", "hall", "terrace", "many", "cloud", "house", "night"]
sign = tempfile.NamedTemporaryFile(suffix=".ttf")  # Blender takes no woff2, and no weight from a variable font
font = instantiateVariableFont(TTFont(DOCS + "/fonts/anybody.woff2"), {"wdth": 92, "wght": 680})
font.flavor = None
font.save(sign.name)
P.FONT = sign.name
t0 = time.time()


def log(*a):
    print(f"[{time.time() - t0:5.0f}s]", *a, flush=True)


def near(points, r=0.16):
    """Where eyes may be: these points, and a little around each, as the pointer moves the view."""
    return [Vector(p) + Vector(d) for p in points for d in ((0, 0, 0), (r, 0, r * 0.5), (-r, 0, r * 0.5), (0, r, -r * 0.5), (0, -r, -r * 0.5))]


DUSK = [(0.0, "#f58a63"), (0.05, "#ffa87c"), (0.13, "#ffd3a8"), (0.24, "#e6dcc0"), (0.4, "#9cc7bd"), (0.65, "#4c97a0"), (1.0, "#1f6674")]
EYE = (-0.95, -5.3, 0.95)


def build_outside():
    sky(DUSK, ((0.75, 0.9, 0.07), "#ff9a5a", 12, 0.9), 0.85)
    s = sun((1, 0.3, 0.16), 2.6, "#ff9a62", 0.03)
    dust = mat("#dccfd0", rough=0.95, var=0.04, scale=0.9)
    k = 1 if draft else 3
    hi = P.ground(EYE, dust, [*np.geomspace(0.75, 14, 200 * k), *np.geomspace(14, 700, 100 * k)[1:]], 220 * k, P.sand)
    lo = P.ground(EYE, dust, [*np.geomspace(0.75, 14, 34), *np.geomspace(14, 700, 62)[1:]], 96, P.dune)
    lo.hide_render = True
    lo.visible_camera = False
    things = P.outside() + tag(P.leaf(T((-DW / 2, -0.09, 0.035)) @ R(rad(-104), 4, "Z")), part=1, keep=True)
    q = flatten(things, "outside")
    log("outside", len(q.data.polygons), "faces")
    tiny = unwrap(q, near([EYE, (-0.4, -2.6, 1.2), (0, -1, 1.4), (0, -0.3, 1.45), (-0.2, -5.3, 1.0)]), near=1.6, far=6, region=(0, 0.612, 1, 1), size=SIZE)
    size = (SIZE, SIZE)
    dusk = bake([q, hi], size, 32 if draft else 160, tiny)
    log("dusk")
    # Then only what comes out of the door, with nothing of the leaf in its way: the page works out that shadow.
    s.hide_render = True
    kit.S.world.node_tree.nodes["Background"].inputs[1].default_value = 0
    still, leaf = split(q, {0}), split(q, {1})
    q.hide_render = leaf.hide_render = True
    P.home()
    P.inner_door()
    box((2.72, 1.5, -0.2), (2.76, 3.6, 2.7), mat("#000000", var=0))
    door = bake([still, hi], size, 48 if draft else 224, tiny)
    leaf.hide_render = False
    still.hide_render = False
    only = bake([leaf], size, 48 if draft else 224, tiny)
    door = np.maximum(door, only) * (1.2, 0.74, 0.4)
    # Behind the door there is no light from it.
    log("door light", float(door.max()), float(np.percentile(dusk, 99)))
    picture(f"{OUT}/outside.avif", dusk, 1.5)
    picture(f"{OUT}/outside-lit.avif", door, 3.2)
    export(f"{OUT}/outside.bin", q, {}, [loose(lo)])


def build_home():
    sky(DUSK, None, 0.5)
    room, leds = P.home()
    inner = P.inner_door()
    q = flatten(room + inner, "home")
    log("home", len(q.data.polygons), "faces")
    eyes = near([EYE, (-0.6, -3, 1.1), (0, -1, 1.4), (0, 0.4, 1.45), (-0.25, 1.35, 1.42), (0.2, 1.9, 1.4), (0.75, 2.5, 1.35), (1.7, 2.55, 1.4)])
    tiny = unwrap(q, eyes, near=1.4, far=7, size=SIZE)
    # The bolts move out from under what holds them, so neither keeps the light off the other.
    bolts, holds, still = split(q, {5, 6}), split(q, {7, 8}), split(q, {0, 2, 3, 4})
    q.hide_render = bolts.hide_render = True
    light = bake([still, holds], (SIZE, SIZE), 64 if draft else 224, tiny)
    holds.hide_render = True
    light = np.maximum(light, bake([bolts], (SIZE, SIZE), 64 if draft else 224, tiny))
    log("baked", float(np.percentile(light, 99)))
    picture(f"{OUT}/home.avif", light, 1.9)
    export(f"{OUT}/home.bin", q, {"leds": [[round(x, 4) for x in l] for l in leds], "cat": P.joints(P.CAT, 12)})


DAY = [(0.0, "#fdeed2"), (0.035, "#e4f1e6"), (0.12, "#b4e0e4"), (0.3, "#6fc3dc"), (0.6, "#2f98c4"), (1.0, "#1a75a8")]
NIGHT = [(0.0, "#e2876a"), (0.045, "#b98077"), (0.11, "#6f8288"), (0.22, "#2f6573"), (0.45, "#124353"), (1.0, "#0a2c3a")]


def build_hall():
    sky([(0, "#000000"), (1, "#000000")], None, 0)
    room, leds = P.hall()
    q = flatten(room, "hall")
    log("hall", len(q.data.polygons), "faces")
    y = P.LOCK_Y
    eyes = near([(1.2, y, 1.4), (2.4, y, 1.4), (3.2, y + 0.2, 1.5), (4.0, y + 0.45, 1.5), (5.5, y + 0.3, 1.5), (7.5, y + 0.1, 1.5), (9.5, y, 1.5), (11, y, 1.5)])
    tiny = unwrap(q, eyes, near=1.0, far=9, size=SIZE)
    light = bake([q], (SIZE, SIZE), 64 if draft else 224, tiny)
    log("baked", float(np.percentile(light, 99)))
    picture(f"{OUT}/hall.avif", light, 2.2)
    export(f"{OUT}/hall.bin", q, {"leds": [[round(v, 3) for v in l] for l in leds], "gap": P.GAP, "cat": P.joints(P.RIDER, -100)})


def build_terrace():
    things = P.terrace()
    new("sea", [(-900, -3000, P.SEA), (4000, -3000, P.SEA), (4000, 3000, P.SEA), (-900, 3000, P.SEA)], [(0, 1, 2, 3)], mat("#1f9fb5", rough=0.4, var=0.1, scale=0.02, spec=0.5))
    sky(DAY, ((-0.4, 0.75, 0.8), "#fff0d0", 8, 0.6), 0.8)
    sun((-0.4, 0.75, 0.8), 4.6, "#ffe6c0", 0.012)
    q = flatten(things, "terrace")
    log("terrace", len(q.data.polygons), "faces")
    eyes = near([(9, 2.6, 1.5), (11, 2.55, 1.5), (12, 2.6, 1.5), (12.9, 3.5, 1.6), (12.6, 3.2, 1.6), (13.1, 3.5, 2.6), (13.2, 3.5, 4)])
    tiny = unwrap(q, eyes, near=1.6, far=2000, size=SIZE)
    light = bake([q], (SIZE, SIZE), 48 if draft else 160, tiny)
    log("baked", float(np.percentile(light, 99)))
    picture(f"{OUT}/terrace.avif", light, 1.5)
    export(f"{OUT}/terrace.bin", q, {"cat": P.joints(P.SUNNY, -72)})


def build_many():
    things, tops = P.many()
    at = (0, -17, 13.5)
    dust = mat("#cfc6cc", rough=0.95, var=0.04, scale=0.3)
    k = 1 if draft else 2
    hi = P.ground(at, dust, [*np.geomspace(5, 60, 240 * k), *np.geomspace(60, 1000, 140 * k)[1:]], 420 * k, P.dunes, 52, 0.7)
    lo = P.ground(at, dust, [*np.geomspace(5, 60, 60), *np.geomspace(60, 1000, 50)[1:]], 104, P.dunes, 52, 0.7)
    lo.hide_render = True
    sky(NIGHT, ((-0.5, 1, 0.05), "#e07a5a", 10, 0.35), 0.42)
    sun((0.75, 0.35, 0.5), 0.5, "#a8cfe0", 0.02)
    q = flatten(things, "many")
    log("many", len(q.data.polygons), "faces")
    tiny = unwrap(q, near([at, (0, -14, 16), (0, -20, 13)], 1), near=10, far=200, region=(0, 0.71, 1, 1), size=SIZE)
    light = bake([q, hi], (SIZE, SIZE), 64 if draft else 224, tiny)
    log("baked", float(np.percentile(light, 99)))
    picture(f"{OUT}/many.avif", light, 1.7)
    export(f"{OUT}/many.bin", q, {"tops": tops}, [loose(lo)])


def save(name, a, quality=88):
    from PIL import Image
    Image.fromarray((np.clip(a, 0, 1) * 255 + 0.5).astype("u1")).save(f"{OUT}/{name}.webp", quality=quality, method=6)
    log(name, a.shape, os.path.getsize(f"{OUT}/{name}.webp") // 1024, "KB")


def model(what, at, yaw, pitch, fov, shift):
    """A small world on a table, without the table."""
    getattr(P, what)()
    sky([(0, "#ffd9b8"), (0.35, "#dfe9df"), (1, "#9fd0d6")], None, 0.85)
    sun((-0.55, -1, 0.85), 3, "#ffdcae", 0.06)
    camera(at, yaw, pitch, fov, shift, (700, 525) if draft else (1400, 1050))
    return shoot(48 if draft else 256, 1.3)


def build_cloud():
    save("cloud", model("on_a_cloud", (3.0, -9.2, 3.3), 18, -14, 26, (0.05, -0.135)))


def build_house():
    save("house", model("at_home", (3.6, -10.8, 4.4), 18, -15.5, 29, (0.02, 0.08)))


def build_night():
    P.good_night()
    P.ground(EYE, mat("#dccfd0", rough=0.95, var=0.04, scale=0.9), [*np.geomspace(0.75, 14, 600), *np.geomspace(14, 700, 300)[1:]], 660, P.sand, 62)
    sky(NIGHT, ((0.2, 1, 0.05), "#e07a5a", 6, 0.3), 0.5)
    sun((-0.75, -0.35, 0.5), 0.55, "#a8cfe0", 0.02)
    w, h, yaw, pitch, fov, sx, sy = *((1200, 480) if draft else (2400, 960)), -10, 4, 41, -0.36, 0.095
    camera(EYE, yaw, pitch, fov, (sx, sy), (w, h))
    a = shoot(64 if draft else 384, 1.7)
    # The sky, as scene.js draws it: colours by height, stars, and the moon behind the door.
    x, y = np.meshgrid((np.arange(w) + 0.5) / h * 2 - w / h + 2 * sx, 1 - (np.arange(h) + 0.5) / h * 2 + 2 * sy)
    x, y, p, q = x * np.tan(np.radians(fov / 2)), y * np.tan(np.radians(fov / 2)), np.radians(pitch), np.radians(yaw)
    d = np.dstack([x, np.cos(p) - y * np.sin(p), np.sin(p) + y * np.cos(p)])
    d /= np.linalg.norm(d, axis=-1, keepdims=True)
    d = np.dstack([d[..., 0] * np.cos(q) - d[..., 1] * np.sin(q), d[..., 0] * np.sin(q) + d[..., 1] * np.cos(q), d[..., 2]])
    c = np.dstack([np.interp(d[..., 2], [z for z, _ in NIGHT], [lin(k)[i] for _, k in NIGHT]) for i in range(3)]) * 0.85
    rnd = np.random.default_rng(3)
    for sx_, sy_, m in zip(rnd.integers(0, w, 420), rnd.integers(0, int(h * 0.62), 420), rnd.random(420) ** 3):
        c[sy_ : sy_ + 1 + (m > 0.3), sx_ : sx_ + 1 + (m > 0.3)] += np.array(lin("#fff0d8")) * (0.25 + 1.4 * m) * np.clip(d[sy_, sx_, 2] / 0.3, 0, 1)
    m = Vector((0.15, 1, 0.23)).normalized()
    r = np.arccos(np.clip(d @ np.array(m[:]), -1, 1)) / 0.195
    k = np.clip((1 - r) * 0.195 / np.radians(fov) * h, 0, 1)[..., None] * 0.94 * np.clip(d[..., 2:] / 0.3, 0, 1) ** 0.5
    c = c * (1 - k) + np.array(lin("#fff0dc")) * 1.5 * k
    save("night", tone(c, 1) * (1 - a[..., 3:]) + a[..., :3] * a[..., 3:], 84)


def loose(o):
    """A ground's own corners, layout and triangles, for `export`."""
    me = o.data
    uv, vi = np.empty(len(me.loops) * 2, "f4"), np.empty(len(me.loops), "i4")
    me.uv_layers["own"].data.foreach_get("uv", uv)
    me.loops.foreach_get("vertex_index", vi)
    at = np.zeros((len(me.vertices), 2), "f4")
    at[vi] = uv.reshape(-1, 2)
    me.calc_loop_triangles()
    return [v.co[:] for v in me.vertices], at.tolist(), 0, [i for t in me.loop_triangles for i in t.vertices]


for name in which:
    clear()
    globals()["build_" + name]()
log("done")
