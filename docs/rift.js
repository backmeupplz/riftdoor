const canvas = document.getElementById("space");
const g = canvas.getContext("2d");
const still = matchMedia("(prefers-reduced-motion: reduce)");
let stars = [], pull = 0;

function fit() {
  const d = Math.min(devicePixelRatio || 1, 2);
  canvas.width = innerWidth * d;
  canvas.height = innerHeight * d;
  // A fixed sequence, so resizing doesn't reshuffle the sky.
  let s = 7;
  const r = () => (s = (s * 16807) % 2147483647) / 2147483647;
  stars = Array.from({ length: Math.min(420, (innerWidth * innerHeight) / 3600) }, () => ({ x: r(), y: r(), z: 0.25 + r() ** 3, t: r() * 7 }));
  draw(0);
}

function draw(time) {
  const { width: w, height: h } = canvas;
  g.clearRect(0, 0, w, h);
  for (const s of stars) {
    const size = s.z * 2.1 * (w / innerWidth);
    const y = (((s.y - (scrollY / innerHeight) * 0.12 * s.z - time * 2e-6 * s.z) % 1) + 1) % 1;
    g.globalAlpha = 0.35 + 0.5 * s.z + 0.15 * Math.sin(time / 700 + s.t);
    g.fillStyle = s.t > 5.6 ? "#ffcf9a" : s.t < 0.8 ? "#9fffe0" : "#dce9f2";
    // The door drags the light around it a little when it opens.
    g.fillRect(s.x * w, y * h, size + pull * 60 * s.z, size);
  }
  pull *= 0.93;
}

function loop(time) {
  if (!still.matches && !document.hidden) draw(time);
  requestAnimationFrame(loop);
}

addEventListener("resize", fit);
addEventListener("scroll", () => still.matches && draw(0), { passive: true });
fit();
requestAnimationFrame(loop);

const door = document.getElementById("door");
door.addEventListener("click", () => {
  door.setAttribute("aria-pressed", door.getAttribute("aria-pressed") !== "true");
  pull = still.matches ? 0 : 1;
});

for (const b of document.querySelectorAll("[data-copy]")) {
  b.addEventListener("click", async () => {
    await navigator.clipboard.writeText(document.getElementById(b.dataset.copy).textContent);
    b.textContent = "Copied";
    setTimeout(() => (b.textContent = "Copy"), 1600);
  });
}
