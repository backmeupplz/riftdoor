const $ = (q) => document.querySelector(q), $$ = (q) => [...document.querySelectorAll(q)];
const clamp = (x) => Math.min(1, Math.max(0, x));

for (const b of $$(".command button, #install button")) {
  b.disabled = false;
  b.addEventListener("click", async () => {
    await navigator.clipboard.writeText(b.parentElement.querySelector("code").textContent);
    b.textContent = "Copied";
    setTimeout(() => (b.textContent = "Copy"), 1600);
  });
}
const os = /android/i.test(navigator.userAgent) ? "android" : /windows/i.test(navigator.userAgent) ? "windows" : "unix";
$("#" + os).checked = true;
// Safari loses its place when the font comes and lines break elsewhere. The program links to #server, and apps before 0.3.2 to #privacy.
document.fonts.ready.then(() => $(":target")?.scrollIntoView({ behavior: "instant" }));

/** As you scroll you walk through the door. What `scene` draws takes the place of the pictures once it's there; where it
 *  can't be drawn, or stops being drawn, the pictures stay. */
async function walk() {
  const root = document.documentElement, canvas = $("canvas"), stops = $$("#walk > section"), door = $("#door"), quantum = $("#quantum"), result = $(".try [role=status]");
  const { scene } = await import("/scene.js");
  const { state, draw, find } = await scene(canvas, "/scene/");
  const aim = { x: 0, y: 0 };
  let scale = Math.min(devicePixelRatio, 2), before = 0, frames = 0, spent = 0, id = 0, forced = 0;

  const fit = () => {
    const { clientWidth: w, clientHeight: h } = canvas, k = Math.min(scale, Math.sqrt(6e6 / (w * h))); // 6 million pixels are plenty
    canvas.width = w * k;
    canvas.height = h * k;
    state.aspect = w / h;
  };
  // Where in the walk the page is. The eye rests while a text is there to be read, and moves on as it leaves.
  const place = () => {
    const y = -$("#walk").getBoundingClientRect().top, h = innerHeight;
    let i = stops.length - 1;
    while (i && y < stops[i].offsetTop) i--;
    if (i === stops.length - 1) return i;
    const x = clamp((y - (stops[i].offsetTop + stops[i].offsetHeight - 1.6 * h)) / (1.6 * h));
    const t = clamp((x - 0.1) / 0.84);
    return i + t * t * (3 - 2 * t);
  };

  function frame(now) {
    id = requestAnimationFrame(frame);
    const took = now - before, dt = Math.min(took, 100);
    before = now;
    const at = place(), to = Math.min(at, state.limit), near = 1 - Math.exp(-dt / 110);
    root.classList.toggle("live", at < state.limit + 0.35); // whoever is faster than their connection gets pictures there
    state.p = Math.abs(to - state.p) > 1.5 ? to : state.p + (to - state.p) * near;
    state.x += (aim.x - state.x) * near * 0.5;
    state.y += (aim.y - state.y) * near * 0.5;
    state.open = 0.97 + 0.03 * state.x + 0.02 * Math.sin(state.time * 0.7); // there's a breeze
    state.time += dt / 1000;
    state.force = forced ? clamp((now - forced) / 3600) : state.force * (1 - near);
    draw();
    if (state.p < 0.3) {
      const [l, t] = find([-0.6, -0.1, 2.28]), [r, b] = find([0.6, -0.1, 0]);
      door.style.cssText = `left:${l * 100}%;width:${(r - l) * 100}%;top:${t * canvas.clientHeight + scrollY}px;height:${(b - t) * canvas.clientHeight}px`;
    }
    // Fewer pixels where they take too long, and pictures where that doesn't help.
    spent += took;
    if (++frames === 40) {
      if (spent / frames > 40) {
        if (scale < 0.6) return stop();
        scale *= 0.75;
        fit();
      }
      frames = spent = 0;
    }
  }
  const go = (on) => { cancelAnimationFrame(id); before = performance.now(); frames = spent = 0; if (on) id = requestAnimationFrame(frame); };
  function stop() {
    go(false);
    seen.disconnect();
    root.classList.remove("live");
  }
  const seen = new IntersectionObserver(([e]) => go(e.isIntersecting), { rootMargin: "20%" });

  root.classList.add("live");
  fit();
  state.p = Math.min(place(), state.limit);
  draw();
  seen.observe($("#walk"));
  addEventListener("resize", fit);
  canvas.addEventListener("webglcontextlost", stop);
  addEventListener("pointermove", (e) => { if (e.pointerType === "mouse") Object.assign(aim, { x: (e.clientX / innerWidth) * 2 - 1, y: 1 - (e.clientY / innerHeight) * 2 }); });
  const say = (label, news) => { quantum.textContent = label; result.textContent = news; if (news) result.scrollIntoView({ block: "nearest" }); };
  let timer;
  quantum.addEventListener("click", () => {
    clearTimeout(timer);
    forced = forced ? 0 : performance.now();
    say("Let a quantum computer try", "");
    if (forced) timer = setTimeout(say, 2600, "Lock it again", "It opened the first lock, and the second one holds.");
  });
}
if (!matchMedia("(prefers-reduced-motion: reduce)").matches && !navigator.connection?.saveData) walk().catch(console.info);
