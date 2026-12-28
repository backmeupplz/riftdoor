"""What every place is made of: materials, shapes and lights."""
import math, os
import bpy, bmesh
import numpy as np
from mathutils import Matrix, Vector

S = bpy.context.scene


def lin(h):
    h = h.lstrip("#")
    c = [int(h[i : i + 2], 16) / 255 for i in (0, 2, 4)]
    return [x / 12.92 if x <= 0.04045 else ((x + 0.055) / 1.055) ** 2.4 for x in c]


def clear():
    bpy.ops.wm.read_factory_settings(use_empty=True)
    global S
    S = bpy.context.scene
    S.render.engine = "CYCLES"
    p = bpy.context.preferences.addons["cycles"].preferences
    p.compute_device_type = "METAL"
    p.get_devices()
    S.cycles.device = "GPU"
    S.view_settings.view_transform = "Raw"
    MATS.clear()


MATS = {}


def mat(color, rough=0.65, var=0.06, scale=2.5, bump=0.0, bscale=40, emit=0.0, metal=0.0, spec=0.35, through=0.0, stretch=None, ghost=False):
    """A matte surface with a little life in it: its colour drifts by `var`, and `bump` roughens it."""
    key = (color, rough, var, scale, bump, bscale, emit, metal, spec, through, stretch, ghost)
    if key in MATS:
        return MATS[key]
    m = bpy.data.materials.new(color)
    m.use_nodes = True
    n, l = m.node_tree.nodes, m.node_tree.links
    b = n["Principled BSDF"]
    c = lin(color)
    b.inputs["Base Color"].default_value = (*c, 1)
    b.inputs["Roughness"].default_value = rough
    b.inputs["Metallic"].default_value = metal
    b.inputs["Specular IOR Level"].default_value = spec
    if emit:
        b.inputs["Emission Color"].default_value = (*c, 1)
        b.inputs["Emission Strength"].default_value = emit
    if through:  # a lampshade
        t = n.new("ShaderNodeBsdfTranslucent")
        t.inputs["Color"].default_value = (*c, 1)
        mix = n.new("ShaderNodeMixShader")
        mix.inputs[0].default_value = through
        l.new(b.outputs[0], mix.inputs[1])
        l.new(t.outputs[0], mix.inputs[2])
        l.new(mix.outputs[0], n["Material Output"].inputs[0])
    if ghost:  # paper that a light can sit in
        path, clear_, mix = n.new("ShaderNodeLightPath"), n.new("ShaderNodeBsdfTransparent"), n.new("ShaderNodeMixShader")
        for a, z in ((path.outputs["Is Shadow Ray"], mix.inputs[0]), (b.outputs[0], mix.inputs[1]), (clear_.outputs[0], mix.inputs[2]), (mix.outputs[0], n["Material Output"].inputs[0])):
            l.new(a, z)
    if var or bump:
        geo = n.new("ShaderNodeNewGeometry")
        src = geo.outputs["Position"]
        if stretch:
            mp = n.new("ShaderNodeMapping")
            mp.inputs["Scale"].default_value = stretch
            l.new(src, mp.inputs[0])
            src = mp.outputs[0]
    if var:
        t = n.new("ShaderNodeTexNoise")
        t.inputs["Scale"].default_value = scale
        t.inputs["Detail"].default_value = 5
        l.new(src, t.inputs["Vector"])
        r = n.new("ShaderNodeMapRange")
        r.inputs["From Min"].default_value, r.inputs["From Max"].default_value = 0.3, 0.7
        r.inputs["To Min"].default_value, r.inputs["To Max"].default_value = 1 - var, 1 + var
        l.new(t.outputs[0], r.inputs[0])
        mul = n.new("ShaderNodeVectorMath")
        mul.operation = "SCALE"
        mul.inputs[0].default_value = c
        l.new(r.outputs[0], mul.inputs["Scale"])
        l.new(mul.outputs[0], b.inputs["Base Color"])
    if bump:
        t = n.new("ShaderNodeTexNoise")
        t.inputs["Scale"].default_value = bscale
        t.inputs["Detail"].default_value = 3
        l.new(src, t.inputs["Vector"])
        bm = n.new("ShaderNodeBump")
        bm.inputs["Strength"].default_value = bump
        bm.inputs["Distance"].default_value = 0.01
        l.new(t.outputs[0], bm.inputs["Height"])
        l.new(bm.outputs[0], b.inputs["Normal"])
    MATS[key] = m
    return m


def new(name, verts, faces, m, bevel=0.0, smooth=False, turn=None, segs=2):
    me = bpy.data.meshes.new(name)
    me.from_pydata([tuple(v) for v in verts], [], faces)
    me.materials.append(m)
    me.update()
    o = bpy.data.objects.new(name, me)
    S.collection.objects.link(o)
    if turn is not None:
        o.matrix_world = turn
    if smooth:
        me.shade_smooth()
    if bevel:
        b = o.modifiers.new("b", "BEVEL")
        b.width, b.segments, b.limit_method, b.angle_limit = bevel, segs, "ANGLE", 0.6
        b.harden_normals = True
        me.shade_smooth()
    return o


def box(a, b, m, bevel=0.008, turn=None, name="box", segs=2):
    (x0, y0, z0), (x1, y1, z1) = a, b
    x0, x1 = sorted((x0, x1)); y0, y1 = sorted((y0, y1)); z0, z1 = sorted((z0, z1))
    v = [(x, y, z) for x in (x0, x1) for y in (y0, y1) for z in (z0, z1)]
    f = [(0, 1, 3, 2), (4, 6, 7, 5), (0, 4, 5, 1), (2, 3, 7, 6), (0, 2, 6, 4), (1, 5, 7, 3)]
    bevel = min(bevel, 0.45 * min(x1 - x0, y1 - y0, z1 - z0))
    return new(name, v, f, m, bevel, turn=turn, segs=segs)


def spin(profile, at, m, segs=32, axis="Z", smooth=True, name="spin", turn=None, round=0):
    """A lathe: (radius, height) pairs turned around an axis, with `round` more between each two on a curve."""
    if round:
        q = [profile[0], *profile, profile[-1]]
        fine = []
        for a, b, c, d in zip(q, q[1:], q[2:], q[3:]):
            for i in range(round + 1):
                t = i / (round + 1)
                fine.append(tuple(max(0, 0.5 * (2 * B + (C - A) * t + (2 * A - 5 * B + 4 * C - D) * t * t + (3 * B - A - 3 * C + D) * t ** 3)) if k == 0 else 0.5 * (2 * B + (C - A) * t + (2 * A - 5 * B + 4 * C - D) * t * t + (3 * B - A - 3 * C + D) * t ** 3) for k, (A, B, C, D) in enumerate(zip(a, b, c, d))))
        profile = fine + [profile[-1]]
    v, f = [], []
    n = len(profile)
    for i in range(segs):
        a = 2 * math.pi * i / segs
        for r, h in profile:
            v.append((r * math.cos(a), r * math.sin(a), h))
    for i in range(segs):
        j = (i + 1) % segs
        for k in range(n - 1):
            f.append((i * n + k, j * n + k, j * n + k + 1, i * n + k + 1))
    R = {"Z": Matrix(), "X": Matrix.Rotation(math.pi / 2, 4, "Y"), "Y": Matrix.Rotation(-math.pi / 2, 4, "X")}[axis]
    o = new(name, v, f, m, turn=Matrix.Translation(at) @ (turn or Matrix()) @ R)
    bm = bmesh.new()
    bm.from_mesh(o.data)
    bmesh.ops.remove_doubles(bm, verts=bm.verts, dist=1e-5)
    bmesh.ops.recalc_face_normals(bm, faces=bm.faces)
    bm.to_mesh(o.data)
    if smooth:
        o.data.shade_smooth()
        o.data.set_sharp_from_angle(angle=0.7)
    return o


def cyl(at, r, h, m, axis="Z", segs=24, edge=0.004, name="cyl"):
    e = min(edge, r * 0.4, h * 0.4)
    return spin([(0, 0), (r - e, 0), (r, e), (r, h - e), (r - e, h), (0, h)], at, m, segs, axis, name=name)


def tube(points, r, m, res=3, name="tube", fine=6):
    """A cable or a wire through these points."""
    c = bpy.data.curves.new(name, "CURVE")
    c.dimensions, c.bevel_depth, c.bevel_resolution, c.resolution_u = "3D", r, res, fine
    s = c.splines.new("BEZIER")
    s.bezier_points.add(len(points) - 1)
    for p, q in zip(s.bezier_points, points):
        p.co = q
        p.handle_left_type = p.handle_right_type = "AUTO"
    c.use_fill_caps = True
    o = bpy.data.objects.new(name, c)
    c.materials.append(m)
    S.collection.objects.link(o)
    return o


def plate(points, depth, m, turn, bevel=0.004, name="plate"):
    """A flat shape of (x, y) points, `depth` thick."""
    n = len(points)
    v = [(x, y, 0) for x, y in points] + [(x, y, depth) for x, y in points]
    f = [tuple(range(n))[::-1], tuple(range(n, 2 * n))] + [(i, (i + 1) % n, n + (i + 1) % n, n + i) for i in range(n)]
    return new(name, v, f, m, bevel, turn=turn)


def words(s, size, m, turn, depth=0.004, font=None, align="CENTER", name="words"):
    c = bpy.data.curves.new(name, "FONT")
    c.body, c.size, c.extrude, c.align_x, c.align_y = s, size, depth / 2, align, "CENTER"
    if font:
        c.font = bpy.data.fonts.load(font, check_existing=True)
    c.materials.append(m)
    o = bpy.data.objects.new(name, c)
    o.matrix_world = turn
    S.collection.objects.link(o)
    return o


def blob(balls, m, res=0.02, name="blob", turn=None):
    """Soft bodies: (x, y, z, radius[, sx, sy, sz]) that melt into each other."""
    d = bpy.data.metaballs.new(name)
    d.resolution = d.render_resolution = res
    d.threshold = 0.6
    for x, y, z, r, *s in balls:
        e = d.elements.new(type="ELLIPSOID" if s else "BALL")
        e.co, e.radius = (x, y, z), r
        if s:
            e.size_x, e.size_y, e.size_z = s
    o = bpy.data.objects.new(name, d)
    S.collection.objects.link(o)
    bpy.context.view_layer.update()
    me = bpy.data.meshes.new_from_object(o.evaluated_get(bpy.context.evaluated_depsgraph_get()))
    bpy.data.objects.remove(o)
    me.materials.clear()
    me.materials.append(m)
    me.shade_smooth()
    o = bpy.data.objects.new(name, me)
    if turn is not None:
        o.matrix_world = turn
    S.collection.objects.link(o)
    return o


def lamp(at, watts, color="#ffb060", size=0.05, name="lamp"):
    d = bpy.data.lights.new(name, "POINT")
    d.energy, d.shadow_soft_size, d.color = watts, size, lin(color)
    o = bpy.data.objects.new(name, d)
    o.location = at
    S.collection.objects.link(o)
    return o


def panel(at, to, w, h, watts, color="#ffffff", spread=math.pi, name="panel"):
    """A soft light of w by h at `at`, facing `to`."""
    d = bpy.data.lights.new(name, "AREA")
    d.shape, d.size, d.size_y, d.energy, d.color, d.spread = "RECTANGLE", w, h, watts, lin(color), spread
    o = bpy.data.objects.new(name, d)
    o.location = at
    o.rotation_euler = (Vector(to) - Vector(at)).to_track_quat("-Z", "Y").to_euler()
    S.collection.objects.link(o)
    return o


def sun(direction, strength, color, angle=0.02):
    d = bpy.data.lights.new("sun", "SUN")
    d.energy, d.color, d.angle = strength, lin(color), angle
    o = bpy.data.objects.new("sun", d)
    o.rotation_euler = (-Vector(direction)).to_track_quat("-Z", "Y").to_euler()
    S.collection.objects.link(o)
    return o


def sky(stops, glow=None, strength=1.0):
    """Colours by height, 0 the horizon and 1 straight up, and `glow` = (direction, colour, sharpness, strength)."""
    w = bpy.data.worlds.new("sky")
    S.world = w
    w.use_nodes = True
    n, l = w.node_tree.nodes, w.node_tree.links
    tc, sep = n.new("ShaderNodeTexCoord"), n.new("ShaderNodeSeparateXYZ")
    l.new(tc.outputs["Generated"], sep.inputs[0])
    r = n.new("ShaderNodeValToRGB")
    e = r.color_ramp.elements
    while len(e) > 1:
        e.remove(e[0])
    for i, (p, c) in enumerate(stops):
        x = e[0] if i == 0 else e.new(p)
        x.position, x.color = p, (*lin(c), 1)
    l.new(sep.outputs["Z"], r.inputs[0])
    out = r.outputs[0]
    if glow:
        d, c, k, s = glow
        dot = n.new("ShaderNodeVectorMath")
        dot.operation = "DOT_PRODUCT"
        dot.inputs[1].default_value = Vector(d).normalized()
        l.new(tc.outputs["Generated"], dot.inputs[0])
        mx = n.new("ShaderNodeMath")
        mx.operation = "MAXIMUM"
        mx.inputs[1].default_value = 0
        l.new(dot.outputs["Value"], mx.inputs[0])
        pw = n.new("ShaderNodeMath")
        pw.operation = "POWER"
        pw.inputs[1].default_value = k
        l.new(mx.outputs[0], pw.inputs[0])
        sc = n.new("ShaderNodeVectorMath")
        sc.operation = "SCALE"
        sc.inputs[0].default_value = [x * s for x in lin(c)]
        l.new(pw.outputs[0], sc.inputs["Scale"])
        ad = n.new("ShaderNodeVectorMath")
        l.new(out, ad.inputs[0])
        l.new(sc.outputs[0], ad.inputs[1])
        out = ad.outputs[0]
    bg = n["Background"]
    l.new(out, bg.inputs[0])
    bg.inputs[1].default_value = strength


def camera(at, yaw, pitch, fov=45, shift=(0, 0), size=(1440, 900)):
    """Yaw 0 looks along +y and turns left; `fov` is the vertical one."""
    d = bpy.data.cameras.new("cam")
    d.sensor_fit, d.angle = "VERTICAL", math.radians(fov)
    d.clip_start, d.clip_end = 0.02, 3000
    d.shift_x, d.shift_y = shift
    o = bpy.data.objects.new("cam", d)
    o.location = at
    o.rotation_euler = (math.radians(90 + pitch), 0, math.radians(yaw))
    S.collection.objects.link(o)
    S.camera = o
    S.render.resolution_x, S.render.resolution_y = size
    S.render.resolution_percentage = 100
    return o


def srgb(c):
    return np.where(c <= 0.0031308, 12.92 * c, 1.055 * np.maximum(c, 1e-9) ** (1 / 2.4) - 0.055)


def tone(c, k=1.0):
    """Light as a picture has it. Each channel burns out by itself, so a bright orange turns yellow and then white."""
    return srgb(1 - np.exp(-np.maximum(c, 0) * k))


def load(path):
    i = bpy.data.images.load(path)
    i.colorspace_settings.name = "Non-Color"
    a = np.empty(i.size[0] * i.size[1] * 4, "f4")
    i.pixels.foreach_get(a)
    a = a.reshape(i.size[1], i.size[0], 4)[::-1]
    bpy.data.images.remove(i)
    return a


def shoot(samples=96, k=1.0):
    """What the camera sees, with nothing where the sky would be."""
    S.cycles.samples = samples
    S.cycles.use_denoising, S.cycles.denoiser = True, "OPENIMAGEDENOISE"
    S.cycles.max_bounces, S.cycles.diffuse_bounces = 8, 5
    S.render.film_transparent = True
    S.render.image_settings.file_format, S.render.image_settings.color_mode, S.render.image_settings.color_depth = "OPEN_EXR", "RGBA", "32"
    S.render.filepath = path = os.path.join(bpy.app.tempdir, "shot.exr")
    bpy.ops.render.render(write_still=True)
    a = load(path)
    os.remove(path)
    return np.dstack([tone(a[..., :3] / np.maximum(a[..., 3:], 1e-4), k), a[..., 3]])


# ---- baking ----------------------------------------------------------------------------------------------------------


def tag(objects, part=0, dens=1.0, keep=False):
    """`part` moves on its own, `dens` is how sharp its light is kept, and `keep` is for what can be seen from anywhere."""
    for o in objects:
        o["part"], o["dens"], o["keep"] = part, dens, keep
    return objects


def flatten(objects, name):
    """One mesh of them all, in the world's coordinates."""
    dg = bpy.context.evaluated_depsgraph_get()
    out = []
    for o in objects:
        me = bpy.data.meshes.new_from_object(o.evaluated_get(dg), preserve_all_data_layers=False, depsgraph=dg)
        me.transform(o.matrix_world)
        if o.matrix_world.determinant() < 0:
            me.flip_normals()
        n = len(me.polygons)
        for a, t, val in (("part", "INT", o.get("part", 0)), ("dens", "FLOAT", o.get("dens", 1.0)), ("keep", "INT", int(o.get("keep", False)))):
            me.attributes.new(a, t, "FACE").data.foreach_set("value", [val] * n)
        while me.uv_layers:
            me.uv_layers.remove(me.uv_layers[0])
        src = o.data.uv_layers.get("own") if o.type == "MESH" else None
        me.uv_layers.new(name="bake")
        if src and len(src.data) == len(me.uv_layers[0].data):
            uv = np.empty(len(src.data) * 2, "f4"); src.data.foreach_get("uv", uv); me.uv_layers[0].data.foreach_set("uv", uv)
        q = bpy.data.objects.new(name, me)
        S.collection.objects.link(q)
        out.append(q)
        o.hide_render = True
        o.hide_set(True)
    bpy.ops.object.select_all(action="DESELECT")
    for q in out:
        q.select_set(True)
    bpy.context.view_layer.objects.active = out[0]
    bpy.ops.object.join()
    q = bpy.context.view_layer.objects.active
    q.name = name
    return q


def seen(me, eyes):
    """Which faces any of the eyes can see."""
    from mathutils.bvhtree import BVHTree
    v = [x.co.copy() for x in me.vertices]
    tree = BVHTree.FromPolygons(v, [tuple(p.vertices) for p in me.polygons])
    keep = np.zeros(len(me.polygons), bool)
    always = np.empty(len(me.polygons), "i4"); me.attributes["keep"].data.foreach_get("value", always)
    for p in me.polygons:
        if always[p.index]:
            keep[p.index] = True
            continue
        c, n = p.center, p.normal
        pts = [c] + [c.lerp(v[i], 0.93) for i in p.vertices]
        if p.area > 0.05:
            q = [v[i] for i in p.vertices]
            pts += [q[0].lerp(q[1], a).lerp(q[-1].lerp(q[len(q) // 2], a), b) for a in (0.05, 0.3, 0.6, 0.95) for b in (0.05, 0.3, 0.6, 0.95)]
        for e in eyes:
            if (e - c).dot(n) <= 0 and p.area < 1:
                continue
            for x in pts:
                d = x - e
                if d.dot(n) >= 0:
                    continue
                hit = tree.ray_cast(e, d.normalized(), d.length - 0.003)
                if hit[0] is None or hit[2] == p.index:
                    keep[p.index] = True
                    break
            if keep[p.index]:
                break
    return keep


def unwrap(q, eyes, near=0.6, far=6, region=(0, 0, 1, 1), size=2048):
    """Lays the faces that can be seen out in the square, larger where the camera gets close. The rest become an object of
    their own, which still stands in the light's way."""
    keep = seen(q.data, eyes)
    rest = q.copy()
    rest.data = q.data.copy()
    S.collection.objects.link(rest)
    for o, drop in ((q, ~keep), (rest, keep)):
        bm = bmesh.new()
        bm.from_mesh(o.data)
        bm.faces.ensure_lookup_table()
        bmesh.ops.delete(bm, geom=[bm.faces[i] for i in np.nonzero(drop)[0]], context="FACES")
        bm.to_mesh(o.data)
        bm.free()
    me = q.data
    bpy.ops.object.select_all(action="DESELECT")
    q.select_set(True)
    bpy.context.view_layer.objects.active = q
    bpy.ops.object.mode_set(mode="EDIT")
    bpy.ops.mesh.select_all(action="SELECT")
    bpy.ops.uv.smart_project(angle_limit=math.radians(60), island_margin=0, correct_aspect=True, scale_to_bounds=False)
    bpy.ops.uv.average_islands_scale()
    bpy.ops.object.mode_set(mode="OBJECT")
    n, L = len(me.polygons), len(me.loops)
    uv = np.empty(L * 2, "f4"); me.uv_layers[0].data.foreach_get("uv", uv); uv = uv.reshape(-1, 2)
    vi = np.empty(L, "i4"); me.loops.foreach_get("vertex_index", vi)
    dens = np.empty(n, "f4"); me.attributes["dens"].data.foreach_get("value", dens)
    # Islands: faces that share an edge both in space and in the layout.
    par = list(range(n))

    def find(a):
        while par[a] != a:
            par[a] = par[par[a]]
            a = par[a]
        return a

    edge = {}
    for p in me.polygons:
        li = list(p.loop_indices)
        for i, l in enumerate(li):
            m = li[(i + 1) % len(li)]
            k = tuple(sorted(((int(vi[l]), *np.round(uv[l], 5).tolist()), (int(vi[m]), *np.round(uv[m], 5).tolist()))))
            if k in edge:
                par[find(p.index)] = find(edge[k])
            else:
                edge[k] = p.index
    cen, area = np.array([p.center[:] for p in me.polygons]), np.array([p.area for p in me.polygons])
    dist = np.sqrt(((cen[:, None] - np.array([e[:] for e in eyes])[None]) ** 2).sum(-1)).min(1)
    groups = {}
    for i in range(n):
        groups.setdefault(find(i), []).append(i)
    x0, y0, x1, y1 = region
    todo, total = [], 0
    for ids in groups.values():
        d = max(near, min(far, float((dist[ids] * area[ids]).sum() / max(area[ids].sum(), 1e-9))))
        loops = [l for i in ids for l in me.polygons[i].loop_indices]
        k = float(dens[ids].mean()) / d
        uv[loops] *= k
        lo, hi = uv[loops].min(0), uv[loops].max(0)
        total += float(np.prod(hi - lo))
        todo.append((ids, loops, lo, hi))
    # What would come out only a few texels large, such as a petal, gets a cell of its own in rows at the top.
    scale, cell = math.sqrt(0.62 / total) * size * min(x1 - x0, y1 - y0), 6
    tiny = [t for t in todo if float(np.max(t[3] - t[2])) * scale < 5]
    across = int(size * (x1 - x0)) // cell
    top = math.ceil(len(tiny) / across) * cell / size
    small = np.zeros(n, bool)
    for t in tiny:
        small[t[0]] = True
    # About as large as they'll end up, since the packer adds its margin to what it's given.
    me.uv_layers[0].data.foreach_set("uv", (uv * math.sqrt(0.62 / total)).astype("f4").ravel())
    me.polygons.foreach_set("select", ~small)
    bpy.ops.object.mode_set(mode="EDIT")
    bpy.ops.mesh.hide(unselected=True)
    bpy.ops.uv.select_all(action="SELECT")
    bpy.ops.uv.pack_islands(rotate=True, rotate_method="ANY", scale=True, margin_method="ADD", margin=3 / size, shape_method="CONCAVE")
    bpy.ops.mesh.reveal()
    bpy.ops.object.mode_set(mode="OBJECT")
    u = np.empty(L * 2, "f4"); me.uv_layers[0].data.foreach_get("uv", u); u = u.reshape(-1, 2)
    u = u * (x1 - x0, y1 - y0 - top) + (x0, y0)
    for i, (_, loops, lo, hi) in enumerate(tiny):
        at = np.array([x0 + (i % across * cell + 1.5) / size, y1 - top + (i // across * cell + 1.5) / size])
        u[loops] = at + (uv[loops] - lo) / np.maximum(hi - lo, 1e-9) * (cell - 3) / size
    me.uv_layers[0].data.foreach_set("uv", u.astype("f4").ravel())
    print("  ", len(todo), "islands,", len(tiny), "tiny in", round(top, 3))
    return round(top * size)


def bake(qs, size, samples, tiny=0, margin=6):
    """All the light on them, in the layout `unwrap` made, whose first `tiny` rows are too fine for the denoiser."""
    im = bpy.data.images.new("bake", size[0], size[1], alpha=False, float_buffer=True)
    im.colorspace_settings.name = "Non-Color"
    mats = {m for q in qs for m in q.data.materials}
    for m in mats:
        n = m.node_tree.nodes.new("ShaderNodeTexImage")
        n.image, n.name = im, "BAKE"
        for x in m.node_tree.nodes:
            x.select = False
        n.select = True
        m.node_tree.nodes.active = n
    S.cycles.samples = samples
    S.cycles.use_denoising = False
    S.cycles.max_bounces, S.cycles.diffuse_bounces = 8, 6
    S.cycles.sample_clamp_indirect = 4
    S.render.bake.margin = margin
    S.render.bake.margin_type = "EXTEND"
    for i, q in enumerate(qs):
        bpy.ops.object.select_all(action="DESELECT")
        q.hide_render = False
        q.select_set(True)
        bpy.context.view_layer.objects.active = q
        S.render.bake.use_clear = i == 0
        bpy.ops.object.bake(type="COMBINED")
    a = np.empty(size[0] * size[1] * 4, "f4")
    im.pixels.foreach_get(a)
    for m in mats:
        m.node_tree.nodes.remove(m.node_tree.nodes["BAKE"])
    bpy.data.images.remove(im)
    a = a.reshape(size[1], size[0], 4)[::-1, :, :3].copy()
    a[tiny:] = clean(a)[tiny:]
    return a


def clean(light):
    """Takes the grain out of it, with the denoiser that Blender brings along."""
    h, w = light.shape[:2]
    s, tree = bpy.data.scenes.new("clean"), bpy.data.node_groups.new("clean", "CompositorNodeTree")
    s.compositing_node_group = tree
    s.render.resolution_x, s.render.resolution_y, s.render.resolution_percentage = w, h, 100
    s.view_settings.view_transform = "Raw"
    s.render.image_settings.file_format, s.render.image_settings.color_depth = "OPEN_EXR", "32"
    s.render.filepath = path = os.path.join(bpy.app.tempdir, "clean.exr")
    im = bpy.data.images.new("light", w, h, alpha=False, float_buffer=True)
    im.colorspace_settings.name = "Non-Color"
    im.pixels.foreach_set(np.dstack([light, np.ones((h, w), "f4")])[::-1].astype("f4").ravel())
    tree.interface.new_socket("Image", in_out="OUTPUT", socket_type="NodeSocketColor")
    a, d, z = (tree.nodes.new(n) for n in ("CompositorNodeImage", "CompositorNodeDenoise", "NodeGroupOutput"))
    a.image = im
    tree.links.new(a.outputs[0], d.inputs[0])
    tree.links.new(d.outputs[0], z.inputs[0])
    bpy.ops.render.render(write_still=True, scene=s.name)
    out = load(path)[..., :3].copy()
    os.remove(path)
    bpy.data.scenes.remove(s); bpy.data.node_groups.remove(tree); bpy.data.images.remove(im)
    return out


def split(q, want):
    """The faces whose part is in `want`, as an object of their own."""
    o = q.copy()
    o.data = q.data.copy()
    S.collection.objects.link(o)
    bm = bmesh.new()
    bm.from_mesh(o.data)
    l = bm.faces.layers.int["part"]
    bmesh.ops.delete(bm, geom=[f for f in bm.faces if f[l] not in want], context="FACES")
    bm.to_mesh(o.data)
    bm.free()
    return o


def export(path, q, meta, extra=()):
    """Triangles as bytes: a JSON header, then positions, uvs, parts and indices, gzipped."""
    import gzip, json
    me = q.data
    me.calc_loop_triangles()
    uv = np.empty(len(me.loops) * 2, "f4"); me.uv_layers[0].data.foreach_get("uv", uv); uv = uv.reshape(-1, 2)
    part = np.empty(len(me.polygons), "i4"); me.attributes["part"].data.foreach_get("value", part)
    co = np.empty(len(me.vertices) * 3, "f4"); me.vertices.foreach_get("co", co); co = co.reshape(-1, 3)
    vi = np.empty(len(me.loops), "i4"); me.loops.foreach_get("vertex_index", vi)
    seen_, V, U, P, I = {}, [], [], [], []
    for t in me.loop_triangles:
        for l in t.loops:
            k = (vi[l], round(float(uv[l][0]) * 8192), round(float(uv[l][1]) * 8192), part[t.polygon_index])
            if k not in seen_:
                seen_[k] = len(V)
                V.append(co[vi[l]]); U.append(uv[l]); P.append(part[t.polygon_index])
            I.append(seen_[k])
    for v, u, p, i in extra:
        I += [len(V) + x for x in i]
        V += list(v); U += list(u); P += [p] * len(v)
    V, U, P = np.array(V, "f4"), np.clip(np.array(U) * (1, -1) + (0, 1), 0, 1), np.array(P, "u2")  # pictures start at the top
    big = len(V) > 65535
    I = np.array(I, "u4" if big else "u2")
    wide = float(np.abs(V).max()) > 60
    lo = V.min(0); span = float((V.max(0) - lo).max())
    pos = V.astype("<f4") if wide else np.round((V - lo) / span * 65535).astype("<u2")
    head = json.dumps({**meta, "n": len(V), "i": len(I), "wide": wide, "big": big, "lo": [round(float(x), 5) for x in lo], "span": round(span, 6)}, separators=(",", ":")).encode()
    head += b" " * (-(len(head) + 4) % 4)
    # Each stream as differences, high bytes apart from low ones: gzip likes that.
    uvq = np.round(U * 65535).astype("<u2")

    def planes(a):
        a = a.reshape(len(a), -1)
        d = np.diff(a.astype("i8"), axis=0, prepend=np.zeros((1, a.shape[1]), "i8")).astype(a.dtype) if a.dtype.kind == "u" else a
        return b"".join(d[:, c].tobytes() for c in range(d.shape[1])) if a.dtype.kind != "u" else b"".join(
            np.frombuffer(d[:, c].copy().tobytes(), "u1").reshape(len(a), -1)[:, b].tobytes() for c in range(d.shape[1]) for b in range(a.dtype.itemsize))
    body = planes(pos) + planes(uvq) + planes(P) + planes(I)
    data = len(head).to_bytes(4, "little") + head + body
    z = gzip.compress(data, 9, mtime=0)
    open(path, "wb").write(z)
    print(path.rsplit("/", 1)[-1], len(V), "vertices", len(I) // 3, "triangles", len(z) // 1024, "KB")


def picture(path, light, k):
    """Light as the renderer reads it: toned, so its dark parts keep their steps, and with all of its colour, since things
    side by side in here are far apart in the place."""
    from PIL import Image
    im = Image.fromarray((tone(light, k) * 255 + 0.5).clip(0, 255).astype("u1"))
    for size, name in ((1, path), (2, path.replace(".avif", "-s.avif"))):  # the small one is for phones
        im.resize((im.width // size, im.height // size), Image.BOX).save(name, quality=70, subsampling="4:4:4", speed=3)
    print(path.rsplit("/", 1)[-1], im.size, os.path.getsize(path) // 1024, "KB")
