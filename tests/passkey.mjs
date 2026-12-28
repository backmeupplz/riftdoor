// The passkey page in a real browser, with the real command line on both ends: makes a passkey, logs a new device in with
// it, and does the same once more with an authenticator that has no such secret to give.
//
//   node tests/passkey.mjs path/to/riftdoor [path/to/chrome]     needs Node 22 or later and Chrome
import { spawn } from 'node:child_process';
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import assert from 'node:assert/strict';

const bin = resolve(process.argv[2]), chrome = process.argv[3] ?? 'google-chrome';
const dir = mkdtempSync(join(tmpdir(), 'riftdoor-passkey-'));
const running = [];
const until = async (what, f) => {
  for (let i = 0; i < 150; i++) {
    const v = await f();
    if (v) return v;
    await new Promise(r => setTimeout(r, 100));
  }
  throw new Error(`never ${what}`);
};
const start = (program, args, env = {}) => {
  const p = spawn(program, args, { env: { ...process.env, ...env } });
  running.push(p);
  p.text = '';
  for (const s of [p.stdout, p.stderr]) s.on('data', d => p.text += d);
  p.done = new Promise((ok, bad) => { p.on('exit', ok); p.on('error', bad) });
  return p;
};
/// Runs riftdoor as `device`, answering what it asks in order; `answer` turns a page's link into its code, and `more`
/// comes after that.
const riftdoor = async (device, args, { lines = [], answer, more = [], fails = false } = {}) => {
  const p = start(bin, args, { RIFTDOOR_DIR: join(dir, device), RIFTDOOR_INSECURE: '1' });
  p.stdin.write(lines.map(l => l + '\n').join(''));
  if (answer) {
    const link = await until('gave a link', () => p.text.match(/http:\/\/\S+/)?.[0]);
    p.stdin.write(['00', await answer(link), ...more, ''].join('\n'));
  }
  p.stdin.end();
  assert.equal(await p.done, fails ? 1 : 0, p.text);
  return p.text;
};

try {
  const server = start(bin, ['serve'], { RIFTDOOR_ADDR: '127.0.0.1:0', RIFTDOOR_UDP: '127.0.0.1:0', RIFTDOOR_DB: join(dir, 'server.db') });
  const port = await until('listened', () => server.text.match(/http:\/\/127\.0\.0\.1:(\d+)/)?.[1]);
  const url = `http://localhost:${port}`; // where browsers allow passkeys without HTTPS

  const browser = start(chrome, ['--headless=new', '--remote-debugging-port=0', '--no-first-run', '--no-sandbox', `--user-data-dir=${join(dir, 'chrome')}`, 'about:blank']);
  const debug = await until('started the browser', () => browser.text.match(/127\.0\.0\.1:\d+/)?.[0]);
  const tab = (await (await fetch(`http://${debug}/json`)).json()).find(t => t.type === 'page');
  const ws = new WebSocket(tab.webSocketDebuggerUrl);
  await new Promise(r => ws.onopen = r);
  const waiting = new Map();
  const errors = [];
  let n = 0;
  ws.onmessage = ({ data }) => {
    const m = JSON.parse(data);
    if (m.method === 'Runtime.exceptionThrown' || m.method === 'Log.entryAdded' && m.params.entry.source !== 'network') errors.push(JSON.stringify(m.params));
    waiting.get(m.id)?.(m);
  };
  const cdp = async (method, params = {}) => {
    ws.send(JSON.stringify({ id: ++n, method, params }));
    const m = await new Promise((ok, bad) => { waiting.set(n, ok); setTimeout(bad, 20_000, new Error(`${method}: no answer`)).unref() });
    assert(!m.error, `${method}: ${m.error?.message}`);
    return m.result;
  };
  const run = async js => (await cdp('Runtime.evaluate', { expression: js, awaitPromise: true, userGesture: true })).result.value;
  const authenticator = hasPrf => cdp('WebAuthn.addVirtualAuthenticator', { options: {
    protocol: 'ctap2', ctap2Version: 'ctap2_1', transport: 'internal', hasResidentKey: true, hasUserVerification: true, isUserVerified: true, hasPrf,
  } });
  for (const d of ['Runtime', 'Log', 'Page', 'WebAuthn']) await cdp(`${d}.enable`);
  let { authenticatorId } = await authenticator(true);

  const shot = async name => process.env.SHOTS && writeFileSync(join(process.env.SHOTS, `${name}.png`), Buffer.from((await cdp('Page.captureScreenshot')).data, 'base64'));
  const shown = id => run(`document.getElementById('${id}').hidden ? '' : document.getElementById('${id}').textContent`);
  const visit = async link => {
    await cdp('Page.navigate', { url: link }); // from the second on, in the tab of the last
    await until('showed its button', () => shown('go').catch(() => ''));
    assert.equal(await run('location.hash'), '', 'the key stays out of the address bar');
  };
  const use = name => async link => {
    await visit(link);
    await shot(name);
    await run(`document.getElementById('go').click()`); // once, or there may be two passkeys, and the wrong one in use
    const code = await until('showed a code', async () => {
      if ((await shown('text')).includes('Use it once now')) await run(`document.getElementById('go').click()`);
      return shown('code');
    });
    await shot(`${name}-code`);
    return code;
  };

  const password = 'correct-horse-battery';
  await riftdoor('a', ['signup', 'me+a@example.com', '--server', url, '--name', 'a'], { lines: [password] });
  await riftdoor('a', ['passkey', 'on'], { lines: [password], answer: use('make') });
  assert.match(await riftdoor('a', ['passkey']), /me\+a@example\.com: 1/);
  await riftdoor('b', ['login', '--passkey', '--server', url, '--name', 'b'], { answer: use('use') });
  const [a, b] = ['a', 'b'].map(d => JSON.parse(readFileSync(join(dir, d, 'state.json'))));
  assert.deepEqual([b.network, b.email], [a.network, a.email]);
  assert.notEqual(a.id, b.id);
  console.log('ok: a passkey logs a new device in and opens the network key');

  // b never ran, so it can't prove itself, and goes with the old password. So does the passkey.
  assert.match(await riftdoor('a', ['password', '--force'], { lines: [password, `${password}-2`] }), /Your passkeys \(1\) went with the old password/);
  assert.match(await riftdoor('a', ['passkey']), /me\+a@example\.com: 0/);
  assert.match(await riftdoor('c', ['login', '--passkey', '--server', url], { answer: use('late'), fails: true }), /no account here has that passkey/);
  await cdp('WebAuthn.clearCredentials', { authenticatorId }); // as riftdoor told us to
  await riftdoor('a', ['passkey', 'on'], { lines: [password], more: [`${password}-2`], answer: use('again') }); // mistyped at first
  await riftdoor('c', ['login', '--passkey', '--server', url], { answer: use('new') });
  assert.equal(JSON.parse(readFileSync(join(dir, 'c', 'state.json'))).email, 'me+a@example.com');
  console.log('ok: a new password ends the old passkeys, and new ones can be made');

  await cdp('WebAuthn.removeVirtualAuthenticator', { authenticatorId });
  ({ authenticatorId } = await authenticator(false));
  await visit(`${url}/passkey#${'0'.repeat(64)}/me@example.com`);
  await run(`document.getElementById('go').click()`);
  await until('refused it', async () => {
    const text = await shown('text');
    if (text.includes('Use it once now')) await run(`document.getElementById('go').click()`);
    return text.includes('can’t unlock a network');
  });
  assert.equal(await shown('code'), '');
  for (const bad of ['', '#', '#12/me@example.com', `#${'0'.repeat(64)}/%2`, `#${'0'.repeat(64)}/read%20the%20code%20out`]) {
    await cdp('Page.navigate', { url: 'about:blank' });
    await cdp('Page.navigate', { url: `${url}/passkey${bad}` });
    await until(`refused ${bad}`, async () => (await shown('text').catch(() => ''))?.includes('with the link riftdoor gives you'));
    assert.equal(await shown('go'), '');
  }
  console.log('ok: a passkey without the secret is refused');
  assert.deepEqual(errors, []);
} finally {
  for (const p of running) p.kill();
  await Promise.allSettled(running.map(p => p.done));
  // Chrome's other processes still write for a moment. All of it again, since maxRetries never looks for new files.
  await until('let go of its folder', () => {
    try { rmSync(dir, { recursive: true, force: true }); return true } catch { return false }
  });
}
