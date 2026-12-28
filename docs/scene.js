// The walk through the door. The light in every place was worked out beforehand (art/), so all that's left to do here is
// to draw it from where you stand. Metres, z up; the front door is at the origin and is entered along +y.

const RAD = Math.PI / 180;
const mix = (a, b, t) => a + (b - a) * t;
const clamp = (x, a = 0, b = 1) => Math.min(b, Math.max(a, x));
const ease = (a, b, x) => ((x = clamp((x - a) / (b - a))), x * x * (3 - 2 * x));

// Where the eye is along the walk, whose whole numbers are the page's sections: at, x, y, z, yaw (left is +), pitch, then
// for a wide window and for a tall one how much it sees (degrees, up and down) and how far the picture is moved off the
// middle (right, up; 1 is half the window).
const PATH = [
  [0.0, -0.95, -5.3, 0.95, -10, 4, 40, 0.34, -0.06, 60, 0, -0.49],
  [0.42, -0.35, -2.5, 1.2, -5, 1, 44, 0.2, -0.02, 58, 0, -0.1],
  [0.7, 0, -0.4, 1.42, -3, -2, 48, 0.08, 0, 60, 0, 0],
  [1.0, -0.3, 1.45, 1.4, -13, -5, 46, 0.3, 0.02, 60, -0.02, 0.3],
  [1.45, 0.3, 2.1, 1.4, -52, -4, 46, 0.24, 0, 58, 0, 0.2],
  [2.0, 0.85, 2.5, 1.34, -90, -4, 42, 0.42, 0, 56, 0.02, 0.34],
  [2.5, 2.3, 2.55, 1.42, -90, -3, 47, 0.06, 0, 60, 0, 0],
  [3.0, 3.3, 2.72, 1.5, -98, -7, 44, 0.24, 0.02, 62, -0.3, 0.34],
  [3.45, 8.2, 2.7, 1.5, -91, -2, 46, 0.1, 0, 60, 0, 0.05],
  [3.74, 11.5, 2.55, 1.5, -90, 0, 48, 0.02, 0, 60, 0, 0],
  [4.0, 12.7, 3.3, 1.62, -102, -2, 46, 0.46, -0.04, 72, 0.76, -0.46],
  [4.45, 13.2, 3.4, 8, -101, 66, 48, 0.2, 0, 62, 0, 0],
  [5.0, 14.4, 3.6, 14.5, -101, -6, 47, 0.22, 0, 74, 0, -0.14],
];
// The last place is laid out around an eye of its own (AT, looking along +y); this is where the walk ends in it.
const AT = [0, -17, 13.5], END = PATH.at(-1), TURN = (END[4] + 4) * RAD;

const COMMON = `
vec3 light(vec3 t) { return -log(1. - min(t, .996)); }
float hash(vec2 p) { vec3 q = fract(vec3(p.xyx) * .1031); q += dot(q, q.yzx + 33.33); return fract((q.x + q.y) * q.z); }
float noise(vec2 p) {
  vec2 i = floor(p), f = fract(p); f = f * f * (3. - 2. * f);
  return mix(mix(hash(i), hash(i + vec2(1, 0)), f.x), mix(hash(i + vec2(0, 1)), hash(i + vec2(1, 1)), f.x), f.y);
}
vec4 film(vec3 c) {
  c = 1. - exp(-max(c, 0.));
  c = mix(12.92 * c, 1.055 * pow(max(c, 1e-6), vec3(1. / 2.4)) - .055, step(.0031308, c));
  return vec4(c + (hash(gl_FragCoord.xy) - .5) / 255., 1.);
}
uniform vec4 ramp[8], glow, glowc;
vec3 sky(vec3 d) { // colours by height, and a glow around the sun
  vec3 c = ramp[0].rgb;
  for (int i = 1; i < 8; i++) c = mix(c, ramp[i].rgb, clamp((d.z - ramp[i - 1].a) / max(ramp[i].a - ramp[i - 1].a, 1e-4), 0., 1.));
  return c + glowc.rgb * pow(max(dot(d, glow.xyz), 0.), glow.w);
}`;

const MESH = [`#version 300 es
in vec3 p; in vec2 t; in float part;
uniform mat4 V, M[10]; uniform vec3 lo; uniform float span;
out vec2 uv; out vec3 w; flat out int id;
void main() { id = int(part + .5); vec4 q = M[id] * vec4(p * span + lo, 1.); w = q.xyz; uv = t; gl_Position = V * q; }`,
`#version 300 es
precision highp float; precision highp int;
in vec2 uv; in vec3 w; flat in int id; out vec4 o;
uniform sampler2D map, lit; uniform vec3 eye, dim; uniform float haze, open, door;
uniform vec4 leaf; // the front door's hinge and edge, seen from above
${COMMON}
float past(vec2 p) { // whether the lantern's light gets past the leaf to p
  vec2 a = vec2(0., 1.25), h = leaf.xy, r = p - a, s = leaf.zw - h;
  float k = r.x * s.y - r.y * s.x, t = ((h.x - a.x) * s.y - (h.y - a.y) * s.x) / k, u = ((h.x - a.x) * r.y - (h.y - a.y) * r.x) / k;
  float soft = .03 + .06 * clamp(1. - t, 0., 1.);
  return t > 1. || t < 0. ? 1. : max(smoothstep(1. - soft, 1. + soft, u), smoothstep(soft, -soft, u));
}
void main() {
  vec3 c = light(texture(map, uv).rgb);
  if (door > 0.) c += light(texture(lit, uv).rgb) * door * (id == 1 ? open : past(w.xy) * step(w.y, abs(w.x) < .75 ? .155 : -.1));
  if (haze > 0.) {
    vec3 d = w - eye; float l = length(d);
    c = mix(c, sky(normalize(vec3(d.xy / l, max(d.z / l, .012)))), 1. - exp(-max(l - 6., 0.) * haze));
  }
  o = film(c * dim);
}`];

const SKY = [`#version 300 es
uniform mat4 I; out vec3 d;
void main() { vec2 p = vec2(gl_VertexID & 1, gl_VertexID >> 1) * 4. - 1.; vec4 q = I * vec4(p, 1., 1.); d = q.xyz / q.w; gl_Position = vec4(p, 1., 1.); }`,
`#version 300 es
precision highp float; in vec3 d; out vec4 o;
uniform vec4 moon, moonc; uniform vec3 eye; uniform float time, stars, sea, clouds;
${COMMON}
float fbm(vec2 p) { float s = 0., a = .5; for (int i = 0; i < 5; i++) { s += a * noise(p); p = mat2(1.6, 1.2, -1.2, 1.6) * p; a *= .5; } return s; }
void main() {
  vec3 n = normalize(d), c = sky(n);
  if (stars > 0. && n.z > 0.) {
    vec2 q = n.xy / (1. + n.z) * 95., i = floor(q); float h = hash(i);
    if (h > .86) c += vec3(1., .95, .86) * stars * smoothstep(.0, .25, n.z) * (h - .84) * 9. * (.7 + .3 * sin(time * (1. + h * 3.) + h * 90.)) * smoothstep(.09 * h, 0., length(fract(q) - .5 - (vec2(hash(i + 7.), hash(i + 3.)) - .5) * .7));
  }
  if (moon.w > 0.) { // much too big, and it fades into the haze
    float r = acos(clamp(dot(n, moon.xyz), -1., 1.)) / moon.w;
    if (r < 1.02) {
      vec3 x = normalize(cross(vec3(0, 0, 1), moon.xyz)), y = cross(moon.xyz, x);
      vec2 q = vec2(dot(n, x), dot(n, y)) / sin(moon.w);
      float seas = smoothstep(.42, .62, fbm(q * 1.35 + 3.7)), rough = fbm(q * 7. + 1.);
      c = mix(c, moonc.rgb * (1.04 - .17 * seas - .1 * rough) * (1. - .12 * r * r * r), (1. - smoothstep(1. - fwidth(r) * 1.5, 1., r)) * moonc.a * smoothstep(.0, .3, n.z));
    }
  }
  if (clouds > 0. && n.z > .01) {
    vec2 q = n.xy / (n.z + .22) * vec2(1.1, 1.1) + time * .003; float f = fbm(q * 1.5 + 2.) , e = fbm(q * 1.5 + 2. + vec2(-.06, .1));
    float k = smoothstep(.5, .74, f) * smoothstep(.03, .16, n.z) * (1. - smoothstep(.5, .85, n.z));
    c = mix(c, mix(vec3(.62, .8, .9), vec3(1.9, 1.8, 1.65), clamp(.55 + (f - e) * 5., 0., 1.)), k * clouds);
  }
  if (sea > 0. && n.z < 0.) {
    float t = (eye.z + 30.) / -n.z; vec2 q = eye.xy + n.xy * t;
    float w = noise(q * vec2(.09, .03) + time * .16) - noise(q * vec2(.05, .07) - time * .12), far = exp(-t * .0011);
    c = mix(sky(normalize(vec3(n.xy, .02))) * vec3(.72, .92, 1.), mix(vec3(.03, .42, .58), vec3(.1, .74, .8), far), .3 + .6 * far) * (1. + .13 * w * far);
    vec2 g = q * .55, i = floor(g); float h = hash(i + floor(time * 1.6 + hash(i) * 9.));
    c += vec3(1.6, 1.4, 1.) * step(.988, h) * far * smoothstep(.62, 0., length(fract(g) - .5)) * smoothstep(-.35, .75, dot(normalize(n.xy), normalize(vec2(.62, .78))));
    c = mix(c, sky(vec3(n.xy, 0.)), smoothstep(-.012, 0., n.z) * .55);
  }
  o = film(c);
}`];

const FLAT = [`#version 300 es
in vec3 p; uniform mat4 V; uniform float far;
void main() { gl_Position = V * vec4(p, 1.); if (far > 0.) gl_Position.z = gl_Position.w; }`, `#version 300 es
void main() {}`];

// Small lights: where and how large, what colour, and how fast they blink.
const GLOW = [`#version 300 es
in vec4 p, c; uniform mat4 V; uniform vec3 R, U; uniform float time; out vec2 q; out vec3 col;
void main() {
  q = vec2(gl_VertexID & 1, gl_VertexID >> 1) * 2. - 1.;
  float b = c.a > 0. ? .2 + .8 * step(.4, fract(sin(floor(time * c.a + p.x * 57.) * 91.7 + p.z * 13.) * 437.5)) : 1.;
  col = c.rgb * b; gl_Position = V * vec4(p.xyz + (R * q.x + U * q.y) * p.w, 1.);
}`, `#version 300 es
precision highp float; in vec2 q; in vec3 col; out vec4 o;
void main() { float r = 1. - min(length(q), 1.); o = vec4(col * r * r * r, 1.); }`];

// Light that travels: a curve through four points, and what runs along it.
const THREAD = [`#version 300 es
in vec3 a, b, c, d; in vec4 k; uniform mat4 V; uniform vec2 size; uniform float show; out float t, side, far; flat out vec4 s;
vec4 at(float t) { float u = 1. - t; return V * vec4(u * u * u * a + 3. * u * u * t * b + 3. * u * t * t * c + t * t * t * d, 1.); }
vec2 seen(vec4 p) { return p.xy / max(p.w, .01) * size / size.y; }
void main() {
  t = float(gl_VertexID >> 1) / 48.; side = float(gl_VertexID & 1) * 2. - 1.; s = k; far = 0.;
  for (int i = gl_VertexID >> 1; i > 0; i--) far += distance(seen(at(float(i) / 48.)), seen(at(float(i - 1) / 48.)));
  vec4 p = at(t); vec2 g = seen(at(t + .004)) - seen(p); g = length(g) > 1e-6 ? normalize(vec2(-g.y, g.x)) : vec2(0);
  p.xy += g * side * max(k.x / p.w, k.y > 3. ? .005 : .0018) * size.y / size * p.w * step(t, show); gl_Position = p;
}`, `#version 300 es
precision highp float; in float t, side, far; flat in vec4 s; out vec4 o; uniform float time, bright; uniform vec3 ink;
void main() {
  float w = 1. - abs(side), e = smoothstep(0., .05, t) * smoothstep(1., .95, t), x = fract((s.y > 3. ? far : t) * s.y - time * s.z + s.w) - .5;
  float a = s.y > 3. ? min(w * 3., 1.) * smoothstep(.3, .25, abs(x)) // many of them are the dashes of a route, as on a map
    : w * w * (.38 + smoothstep(.16, 0., abs(x)) * step(x, .02) + smoothstep(.03, 0., abs(x)) * 1.5);
  a = min(a * e * bright, 1.); o = vec4(ink * a, a);
}`];

const lin = (h) => [1, 3, 5].map((i) => ((c) => (c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4))(parseInt(h.slice(i, i + 2), 16) / 255));
const unit = (v) => { const n = Math.hypot(...v); return v.map((x) => x / n); };
const turned = ([x, y, z], a) => [x * Math.cos(a) - y * Math.sin(a), x * Math.sin(a) + y * Math.cos(a), z];
// The skies, as art/build.py has them; k is its strength there times the exposure.
const air = (k, ramp, glow, glowc, more) => ({
  ramp: [...ramp, ...Array(8 - ramp.length).fill(ramp.at(-1))].flatMap(([z, c]) => [...lin(c).map((x) => x * k), z]),
  glow: [...unit(glow.slice(0, 3)), glow[3]], glowc: [...lin(glowc[0]).map((x) => x * glowc[1] * k), 0],
  moon: [0, 0, 1, 0], moonc: [0, 0, 0, 0], stars: 0, sea: 0, clouds: 0, ...more,
});
const DUSK = air(1.275, [[0, "#f58a63"], [0.05, "#ffa87c"], [0.13, "#ffd3a8"], [0.24, "#e6dcc0"], [0.4, "#9cc7bd"], [0.65, "#4c97a0"], [1, "#1f6674"]], [0.75, 0.9, 0.07, 12], ["#ff9a5a", 0.9],
  { moon: [...unit([0.15, 1, 0.23]), 0.195], moonc: [...lin("#fff0dc").map((x) => x * 1.7), 0.66] });
const DAY = air(1.2, [[0, "#fdeed2"], [0.035, "#e4f1e6"], [0.12, "#b4e0e4"], [0.3, "#6fc3dc"], [0.6, "#2f98c4"], [1, "#1a75a8"]], [-0.4, 0.75, 0.8, 8], ["#fff0d0", 0.6], { sea: 1, clouds: 1 });
const NIGHT = air(0.72, [[0, "#e2876a"], [0.045, "#b98077"], [0.11, "#6f8288"], [0.22, "#2f6573"], [0.45, "#124353"], [1, "#0a2c3a"]], [...turned([-0.5, 1, 0.05], TURN), 10], ["#e07a5a", 0.35],
  { stars: 1, moon: [...turned(unit([0.36, 1, 0.12]), TURN), 0.1], moonc: [...lin("#fff0dc").map((x) => x * 1.6), 0.95] });
const between = (a, b, t) => Object.fromEntries(Object.entries(a).map(([k, v]) => [k, Array.isArray(v) ? v.map((x, i) => mix(x, b[k][i], t)) : mix(v, b[k], t)]));

const ID = [1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1];
const move = (x, y, z) => [1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, x, y, z, 1];
const times = (a, b) => b.map((_, i) => { const c = i & 12, r = i & 3; return a[r] * b[c] + a[r + 4] * b[c + 1] + a[r + 8] * b[c + 2] + a[r + 12] * b[c + 3]; });
const turn = (x, y, a) => { const c = Math.cos(a), s = Math.sin(a); return [c, s, 0, 0, -s, c, 0, 0, 0, 0, 1, 0, x - c * x + s * y, y - s * x - c * y, 0, 1]; };
const nod = ([x, y, z], yaw, pitch) => { const c = Math.cos(pitch), s = Math.sin(pitch); return times(turn(x, y, yaw), times(move(x, y, z), times([1, 0, 0, 0, 0, c, s, 0, 0, -s, c, 0, 0, 0, 0, 1], move(-x, -y, -z)))); };

export async function scene(canvas, base) {
  const gl = canvas.getContext("webgl2", { alpha: false, stencil: true, antialias: true, powerPreference: "high-performance", failIfMajorPerformanceCaveat: true });
  if (!gl) throw new Error("no WebGL 2");
  const aniso = gl.getExtension("EXT_texture_filter_anisotropic");
  const size = Math.max(screen.width, screen.height) < 1000 ? "-s" : ""; // a phone gets a quarter of the texels

  const aside = gl.getExtension("KHR_parallel_shader_compile");
  const program = async ([vs, fs], names) => {
    const p = gl.createProgram();
    for (const [t, s] of [[gl.VERTEX_SHADER, vs], [gl.FRAGMENT_SHADER, fs]]) {
      const x = gl.createShader(t);
      gl.shaderSource(x, s);
      gl.compileShader(x);
      gl.attachShader(p, x);
    }
    names.forEach((n, i) => gl.bindAttribLocation(p, i, n));
    gl.linkProgram(p);
    // The first visit compiles these for half a second or more. Asking about them sooner would hold the page up for as long.
    while (aside && !gl.getProgramParameter(p, aside.COMPLETION_STATUS_KHR)) await new Promise(requestAnimationFrame);
    if (!gl.getProgramParameter(p, gl.LINK_STATUS)) throw new Error(gl.getProgramInfoLog(p) + gl.getAttachedShaders(p).map((x) => gl.getShaderInfoLog(x)).join());
    const u = {};
    for (let i = gl.getProgramParameter(p, gl.ACTIVE_UNIFORMS); i--; ) {
      const n = gl.getActiveUniform(p, i).name;
      u[n.replace("[0]", "")] = gl.getUniformLocation(p, n);
    }
    return { p, u };
  };

  const get = async (url) => { const r = await fetch(url); if (!r.ok) throw new Error(url); return r; };

  const texture = async (url) => {
    const blob = await (await get(url)).blob();
    const img = await createImageBitmap(blob, { colorSpaceConversion: "none" });
    const t = gl.createTexture();
    gl.bindTexture(gl.TEXTURE_2D, t);
    gl.texImage2D(gl.TEXTURE_2D, 0, gl.SRGB8_ALPHA8, gl.RGBA, gl.UNSIGNED_BYTE, img);
    gl.generateMipmap(gl.TEXTURE_2D);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, gl.LINEAR_MIPMAP_LINEAR);
    if (aniso) gl.texParameteri(gl.TEXTURE_2D, aniso.TEXTURE_MAX_ANISOTROPY_EXT, 8);
    img.close();
    return t;
  };

  const buffers = (lists, { each = 0, index } = {}) => {
    const vao = gl.createVertexArray();
    gl.bindVertexArray(vao);
    lists.forEach(([a, size, type = gl.FLOAT, norm = false, stride = 0, offset = 0], i) => {
      if (a) {
        gl.bindBuffer(gl.ARRAY_BUFFER, gl.createBuffer());
        gl.bufferData(gl.ARRAY_BUFFER, a, gl.STATIC_DRAW);
      }
      gl.enableVertexAttribArray(i);
      gl.vertexAttribPointer(i, size, type, norm, stride, offset);
      gl.vertexAttribDivisor(i, each);
    });
    if (index) {
      gl.bindBuffer(gl.ELEMENT_ARRAY_BUFFER, gl.createBuffer());
      gl.bufferData(gl.ELEMENT_ARRAY_BUFFER, index, gl.STATIC_DRAW);
    }
    gl.bindVertexArray(null);
    return vao;
  };

  const mesh = async (url) => {
    const buf = await new Response((await get(url)).body.pipeThrough(new DecompressionStream("gzip"))).arrayBuffer();
    const bytes = new Uint8Array(buf), n = new DataView(buf).getUint32(0, true);
    const m = JSON.parse(new TextDecoder().decode(bytes.subarray(4, 4 + n)));
    let at = 4 + n;
    // The other half of `export` in art/kit.py: differences, all their low bytes first.
    const read = (count, cols, size) => {
      const a = new (size > 2 ? Uint32Array : Uint16Array)(count * cols);
      for (let c = 0; c < cols; c++, at += count * size)
        for (let i = 0, v = 0; i < count; i++) {
          for (let b = 0; b < size; b++) v += bytes[at + b * count + i] << (8 * b);
          a[i * cols + c] = v;
        }
      return a;
    };
    let pos;
    if (m.wide) {
      const f = new Float32Array(buf.slice(at, (at += m.n * 12)));
      pos = new Float32Array(m.n * 3).map((_, i) => f[(i % 3) * m.n + ((i / 3) | 0)]);
      Object.assign(m, { lo: [0, 0, 0], span: 1 });
    } else pos = read(m.n, 3, 2);
    const uv = read(m.n, 2, 2), part = read(m.n, 1, 2);
    m.vao = buffers([[pos, 3, m.wide ? gl.FLOAT : gl.UNSIGNED_SHORT, !m.wide], [uv, 2, gl.UNSIGNED_SHORT, true], [part, 1, gl.UNSIGNED_SHORT]], { index: read(m.i, 1, m.big ? 4 : 2) });
    return m;
  };

  const place = async (name, lit) => {
    const [m, map, more] = await Promise.all([mesh(`${base}${name}.bin`), texture(`${base}${name}${size}.avif`), lit && texture(`${base}${lit}${size}.avif`)]);
    return { ...m, map, lit: more || map };
  };
  const glows = (list) => ({ n: list.length, vao: buffers([[new Float32Array(list.flat()), 4, gl.FLOAT, false, 32, 0], [null, 4, gl.FLOAT, false, 32, 16]], { each: 1 }) });
  /** Curves of four points each, with how wide they are, how many lights are on them, how fast, and since when. */
  const threads = (list) => ({ n: list.length, vao: buffers([0, 1, 2, 3, 4].map((i) => [i ? null : new Float32Array(list.flat(2)), i < 4 ? 3 : 4, gl.FLOAT, false, 64, i * 12]), { each: 1 }) });

  const hole = buffers([[new Float32Array([-0.53, 0.16, 0.02, 0.53, 0.16, 0.02, -0.53, 0.16, 2.18, 0.53, 0.16, 2.18]), 3]]); // reaches behind the frame
  const [outside, home, solid, sky, flat, glow, thread] = await Promise.all([
    place("outside", "outside-lit"), place("home"),
    program(MESH, ["p", "t", "part"]), program(SKY, []), program(FLAT, ["p"]), program(GLOW, ["p", "c"]), program(THREAD, ["a", "b", "c", "d", "k"]),
  ]);
  const has = { outside, home }, P = { mesh: solid, sky, flat, glow, thread };
  has.homeGlow = glows([[1.45, 4.1, 1.18, 0.8, 0.3, 0.13, 0.045, 0], [0, 1.25, 2.42, 0.75, 0.26, 0.16, 0.08, 0], ...has.home.leds.map(([x, y, z], i) => [x, y - 0.004, z, 0.026, 0.3, 1.3, 0.85, 1.3 + i * 0.7])]);

  const state = { p: 0, limit: 2.1, open: 1, force: 0, x: 0, y: 0, time: 0, aspect: 1 };

  // The rest comes while you look around. Until it's here, the next door stays shut.
  const rest = (async () => {
    has.hall = await place("hall");
    const led = [[0.25, 1, 0.7], [1, 0.62, 0.15], [1, 0.25, 0.12]];
    has.hallGlow = glows(has.hall.leds.map(([x, y, z, c], i) => [x, y, z, 0.017, ...led[c].map((v) => v * 1.5), 0.6 + ((i * 7) % 11) * 0.35]));
    state.limit = 3.35;
    has.terrace = await place("terrace");
    has.out = threads([[[15.25, 2.15, 0.95], [16.6, 2.9, 2], [60, 24, 5], [330, 150, -29], [0.012, 17, 1.2, 0]]]);
    state.limit = 4.3;
    has.many = await place("many");
    const world = times(move(END[1], END[2], END[3]), times(turn(0, 0, TURN), move(...AT.map((v) => -v))));
    const put = ([x, y, z]) => [0, 1, 2].map((i) => world[i] * x + world[i + 4] * y + world[i + 8] * z + world[i + 12]);
    has.world = world;
    const t = has.many.tops, pairs = [[0, 1], [0, 2], [1, 3], [2, 3], [1, 4], [3, 6], [2, 5], [4, 6], [5, 7], [6, 7], [4, 8], [0, 3], [6, 8]];
    has.net = threads(pairs.map(([i, j], n) => {
      const [a, b] = [t[i], t[j]], h = 0.24 * Math.hypot(a[0] - b[0], a[1] - b[1]);
      return [put(a), put([mix(a[0], b[0], 0.25), mix(a[1], b[1], 0.25), a[2] + h]), put([mix(a[0], b[0], 0.75), mix(a[1], b[1], 0.75), b[2] + h]), put(b), [0.2, 2, 0.16 + (n % 4) * 0.03, n * 0.37]];
    }));
    state.limit = 9;
  })();

  const at = (p) => { // a curve through the points of the path, without corners
    let i = 0;
    while (i < PATH.length - 2 && p > PATH[i + 1][0]) i++;
    const a = PATH[i], b = PATH[i + 1], h = b[0] - a[0], t = clamp((p - a[0]) / h), t2 = t * t, t3 = t2 * t;
    const slope = (j, k) => { const l = PATH[j - 1], r = PATH[j + 1]; return l && r ? (r[k] - l[k]) / (r[0] - l[0]) : 0; };
    return a.map((v, k) => (2 * t3 - 3 * t2 + 1) * v + (t3 - 2 * t2 + t) * h * slope(i, k) + (3 * t2 - 2 * t3) * b[k] + (t3 - t2) * h * slope(i + 1, k));
  };

  const look = () => {
    const c = at(state.p), tall = 1 - ease(0.62, 1.5, state.aspect), near = state.p > 4.45 ? 6 : 1;
    const yaw = c[4] * RAD, pitch = c[5] * RAD, f = 1 / Math.tan((mix(c[6], c[9], tall) * RAD) / 2), g = state.aspect / f;
    const sx = mix(c[7], c[10], tall), sy = mix(c[8], c[11], tall);
    const r = [Math.cos(yaw), Math.sin(yaw), 0], d = [-Math.sin(yaw) * Math.cos(pitch), Math.cos(yaw) * Math.cos(pitch), Math.sin(pitch)];
    const u = [r[1] * d[2] - r[2] * d[1], r[2] * d[0] - r[0] * d[2], r[0] * d[1] - r[1] * d[0]];
    const e = [0, 1, 2].map((i) => c[i + 1] + (r[i] * state.x * 0.13 + u[i] * state.y * 0.07) * near);
    const n = 0.03, z = 2400, A = (z + n) / (z - n), B = (-2 * z * n) / (z - n);
    const rows = [r.map((v, i) => v / g + d[i] * sx), u.map((v, i) => v * f + d[i] * sy), d.map((v) => v * A), d];
    const V = [0, 1, 2].flatMap((i) => rows.map((q) => q[i])).concat(rows.map((q, i) => -(q[0] * e[0] + q[1] * e[1] + q[2] * e[2]) + (i === 2 ? B : 0)));
    const I = [...r.map((v) => v * g), 0, ...u.map((v) => v / f), 0, 0, 0, 0, 0, ...d.map((v, i) => v - r[i] * g * sx - (u[i] / f) * sy), 1];
    return { V, I, e, r, u };
  };

  function draw() {
    const { width: W, height: H } = canvas, { p, time } = state;
    const c = look(), [x, y] = c.e;
    const swing = -state.open * 104 * RAD, inner = ease(2.2, 2.5, p) * 124 * RAD, exit = ease(3.42, 3.72, p) * 160 * RAD;
    const night = ease(4.14, 4.55, p), sky_ =p > 3 ? (night > 0 ? between(DAY, NIGHT, night) : DAY) : DUSK;

    gl.viewport(0, 0, W, H);
    gl.clear(gl.COLOR_BUFFER_BIT | gl.DEPTH_BUFFER_BIT | gl.STENCIL_BUFFER_BIT);
    gl.enable(gl.DEPTH_TEST);
    gl.enable(gl.CULL_FACE);

    const use = ({ p, u }, values, air) => {
      gl.useProgram(p);
      for (const [k, v] of Object.entries({ V: c.V, time, eye: c.e, ...air, ...values })) {
        if (!u[k]) continue;
        if (typeof v === "number") gl.uniform1f(u[k], v);
        else if (k === "ramp") gl.uniform4fv(u[k], v);
        else if (v.length > 4) gl.uniformMatrix4fv(u[k], false, v);
        else gl[`uniform${v.length}f`](u[k], ...v);
      }
    };
    const paint = (m, parts = {}, values = {}, all = ID) => {
      use(P.mesh, { M: Array.from({ length: 10 }, (_, i) => parts[i] || all).flat(), lo: m.lo, span: m.span, dim: [1, 1, 1], haze: 0, door: 0, ...values }, sky_);
      gl.uniform1i(P.mesh.u.lit, 1);
      [m.map, m.lit].forEach((t, i) => { gl.activeTexture(gl.TEXTURE0 + i); gl.bindTexture(gl.TEXTURE_2D, t); });
      gl.bindVertexArray(m.vao);
      gl.drawElements(gl.TRIANGLES, m.i, m.big ? gl.UNSIGNED_INT : gl.UNSIGNED_SHORT, 0);
    };
    const sky = () => {
      use(P.sky, { I: c.I, ...(night && state.aspect <= 1 && { moon: [0, 0, 1, 0] }) }, sky_); // on an upright screen the text would lie on this moon
      gl.bindVertexArray(null);
      gl.depthFunc(gl.LEQUAL);
      gl.drawArrays(gl.TRIANGLES, 0, 3);
      gl.depthFunc(gl.LESS);
    };
    const add = (what, g, count, values) => { // light on top of what's there
      use(what, values);
      gl.bindVertexArray(g.vao);
      gl.enable(gl.BLEND);
      gl.blendFunc(gl.ONE, what === P.glow ? gl.ONE_MINUS_SRC_COLOR : gl.ONE_MINUS_SRC_ALPHA);
      gl.depthMask(false);
      gl.disable(gl.CULL_FACE);
      gl.drawArraysInstanced(gl.TRIANGLE_STRIP, 0, count, g.n);
      gl.enable(gl.CULL_FACE);
      gl.depthMask(true);
      gl.disable(gl.BLEND);
    };
    const shine = (g) => add(P.glow, g, 4, { R: c.r, U: c.u });
    const run = (g, ink, bright, show = 1) => add(P.thread, g, 98, { size: [W, H], ink, bright, show });

    // A cat looks at the pointer, and now and then at nothing in particular.
    const idle = Math.sin(time * 0.31) * Math.sin(time * 0.17 + 1), head = [-state.x * 0.55 + idle * 0.35, -state.y * 0.22 + Math.sin(time * 0.23) * 0.06];
    const cat = ([neck, tail]) => ({ 2: nod(neck, ...head), 3: turn(tail[0], tail[1], Math.sin(time * 1.1) * 0.14 + Math.sin(time * 0.37) * 0.1) });

    const home = () => {
      const { force } = state, rattle = force > 0 && force < 1 ? Math.sin(force * 60) * 0.006 * (1 - force) : 0;
      const door = turn(2.69, 3.05, inner + rattle), slide = (k) => times(door, move(0, 0.075 * k, 0));
      paint(has.home, { ...cat(has.home.cat), 4: door, 7: door, 5: slide(Math.max(ease(0.05, 0.3, force), ease(2.08, 2.18, p))), 6: slide(ease(2.12, 2.24, p)) });
    };
    const hall = () => {
      const { gap, cat: [neck] } = has.hall, long = gap * 7, parts = { 8: turn(11.98, 3.05, exit) };
      for (let i = 0; i < 7; i++) parts[i + 1] = move((((i + 0.5) * gap + time * 0.34) % long) - (i + 0.5) * gap - 0.25, 0, 0);
      parts[9] = times(parts[3], nod(neck, ...head));
      paint(has.hall, parts);
      shine(has.hallGlow);
    };

    if (p > 4.45) {
      paint(has.many, {}, { haze: 0.0022 }, has.world);
      sky();
      run(has.net, [0.55, 1, 0.86], 1, ease(4.62, 5, p) * 1.05);
    } else if (x > 2.72) {
      if (x < 13.3 && p < 4.05) {
        if (x < 4) home();
        hall();
      }
      if (x > 11.9 || exit > 0) {
        paint(has.terrace, cat(has.terrace.cat), { haze: 0.0011, dim: [mix(1, 0.3, night), mix(1, 0.34, night), mix(1, 0.5, night)] });
      }
      sky();
      if (x > 11.9) run(has.out, [0.93, 0.33, 0.2], ease(3.74, 3.95, p) * (1 - night));
    } else {
      if (y < -0.25) {
        paint(has.outside, { 1: turn(-0.5, -0.09, swing + 104 * RAD) }, { haze: 0.012, door: 1, open: ease(0.1, 1, state.open), leaf: [-0.5, -0.09, -0.5 + Math.cos(swing), -0.09 + Math.sin(swing)] });
        sky();
        // From here on, only through the door: mark its opening, and clear what was behind it.
        gl.enable(gl.STENCIL_TEST);
        gl.disable(gl.CULL_FACE);
        gl.colorMask(false, false, false, false);
        gl.stencilFunc(gl.ALWAYS, 1, 255);
        gl.stencilOp(gl.KEEP, gl.KEEP, gl.REPLACE);
        for (const far of [0, 1]) {
          use(P.flat, { far });
          gl.bindVertexArray(hole);
          gl.drawArrays(gl.TRIANGLE_STRIP, 0, 4);
          gl.stencilFunc(gl.EQUAL, 1, 255);
          gl.stencilOp(gl.KEEP, gl.KEEP, gl.KEEP);
          gl.depthFunc(gl.ALWAYS);
        }
        gl.depthFunc(gl.LESS);
        gl.colorMask(true, true, true, true);
        gl.enable(gl.CULL_FACE);
      }
      if (state.open > 0.02) {
        home();
        if (inner > 0) hall();
        shine(has.homeGlow);
      }
      gl.disable(gl.STENCIL_TEST);
    }
  }

  /** Where a point of the place is in the window, from 0 to 1. */
  const find = ([x, y, z]) => { const { V } = look(), q = [0, 1, 3].map((i) => V[i] * x + V[i + 4] * y + V[i + 8] * z + V[i + 12]); return [0.5 + q[0] / q[2] / 2, 0.5 - q[1] / q[2] / 2]; };

  return { gl, state, draw, find, rest };
}
