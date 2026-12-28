// Takes the pictures that browsers without WebGL 2 show, and the one for links, from what the others draw.
// npm i playwright && node art/pictures.mjs, once build.py has filled docs/scene.
import { createServer } from "node:http";
import { readFile, writeFile } from "node:fs/promises";
import { chromium } from "playwright";

const docs = new URL("../docs/", import.meta.url);
const types = { html: "text/html", js: "text/javascript", css: "text/css", woff2: "font/woff2", webp: "image/webp", svg: "image/svg+xml" };
const server = createServer(async (req, res) => {
  const path = new URL(req.url, "http://x").pathname.slice(1) || "index.html";
  const file = await readFile(new URL(path, docs)).catch(() => null);
  res.writeHead(file ? 200 : 404, { "content-type": types[path.split(".").pop()] || "text/plain" }).end(file);
}).listen(0, "127.0.0.1");
await new Promise((go) => server.once("listening", go));

const browser = await chromium.launch({ args: ["--use-angle=metal", "--enable-gpu", "--ignore-gpu-blocklist"] });
try {
  const page = await browser.newPage({ viewport: { width: 1200, height: 630 } });
  await page.goto(`http://127.0.0.1:${server.address().port}/robots.txt`);
  const shots = await page.evaluate(async () => {
    const { scene } = await import("/scene.js");
    const canvas = document.createElement("canvas"), { state, draw, rest } = await scene(canvas, "/scene/");
    await rest;
    const shoot = (p, width, height, quality = 0.84) => {
      Object.assign(canvas, { width, height });
      Object.assign(state, { p, time: 5.4, open: 0.97, aspect: width / height });
      draw();
      return canvas.toDataURL("image/webp", quality);
    };
    // As wide as windows get: a narrower one leaves out the sides, and then sees just what the renderer would show it.
    const all = [0, 1, 2, 3, 4, 5].flatMap((p) => [[`${p}.webp`, shoot(p, 2400, 1080)], [`${p}-tall.webp`, shoot(p, 1240, 2000)]]);
    return [...all, ["og", shoot(0, 2640, 1260, 0.95)]];
  });
  for (const [name, url] of shots) if (name !== "og") await writeFile(new URL(`scene/${name}`, docs), Buffer.from(url.split(",")[1], "base64"));

  // The picture for links. X writes the title over the lower left corner, and some crop the edges, so nothing to read is there.
  await page.setContent(`<style>
    @font-face { font-family: Anybody; src: url(/fonts/anybody.woff2); font-weight: 100 900; font-stretch: 50% 150% }
    body { margin: 0; overflow: hidden; color: #12303a; font-family: Anybody }
    img { position: absolute; left: 0; top: 0; height: 630px }
    div { position: absolute; left: 72px; top: 60px; width: 640px }
    p, h1 { margin: 0; text-wrap: balance }
    p { font-size: 50px; font-weight: 750; letter-spacing: -.01em }
    h1 { margin: 44px 0 26px; font-size: 78px; font-weight: 790; font-stretch: 92%; line-height: 1; letter-spacing: -.014em }
    h1 + p { font-size: 32px; font-weight: 520; line-height: 1.3; letter-spacing: 0 }
  </style><img src="${shots.at(-1)[1]}"><div><p>Riftdoor</p><h1>A door that opens into your own network</h1><p>It joins your phones, computers and servers, and it's free and open source</p></div>`);
  await page.evaluate(() => Promise.all([document.fonts.ready, document.images[0].decode()]));
  await page.screenshot({ path: new URL("og.jpg", docs).pathname, type: "jpeg", quality: 92 });

  // And the icon for home screens and chats, which take no SVG.
  await page.setViewportSize({ width: 180, height: 180 });
  await page.setContent(`<body style="margin: 0; height: 100vh; display: grid; place-items: center; background: linear-gradient(#9cc7bd, #ffd3a8 62%, #f8a77b)"><img src="/favicon.svg" width="124">`);
  await page.evaluate(() => document.images[0].decode());
  await page.screenshot({ path: new URL("icon.png", docs).pathname });
} finally {
  await browser.close();
  server.close();
}
