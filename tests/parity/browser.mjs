// Headless Chrome over the DevTools protocol + a tiny static file server (no npm deps).
import { spawn } from 'node:child_process';
import { createServer } from 'node:http';
import { existsSync, mkdtempSync, readFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { extname, join } from 'node:path';

const CHROME = process.env.CHROME ?? '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome';

export const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

const MIME = { '.html': 'text/html', '.js': 'text/javascript', '.wasm': 'application/wasm', '.png': 'image/png' };

export function serve(dir) {
  const server = createServer((req, res) => {
    const path = join(dir, decodeURIComponent(new URL(req.url, 'http://x').pathname));
    const file = path.endsWith('/') ? join(path, 'index.html') : path;
    if (!file.startsWith(dir) || !existsSync(file)) {
      res.writeHead(404).end();
      return;
    }
    res.writeHead(200, { 'content-type': MIME[extname(file)] ?? 'application/octet-stream' });
    res.end(readFileSync(file));
  });
  return new Promise((r) => server.listen(0, '127.0.0.1', () => r(server)));
}

export async function launchChrome(WINDOW, SCALE = 2) {
  const profile = mkdtempSync(join(tmpdir(), 'mfr-parity-chrome-'));
  const proc = spawn(CHROME, [
    '--headless=new', '--remote-debugging-port=0', `--user-data-dir=${profile}`,
    '--enable-unsafe-swiftshader', '--use-angle=swiftshader', '--hide-scrollbars',
    `--force-device-scale-factor=${SCALE}`, `--window-size=${WINDOW.width},${WINDOW.height}`,
    '--no-first-run', '--no-default-browser-check', 'about:blank',
  ], { stdio: 'ignore' });
  const portFile = join(profile, 'DevToolsActivePort');
  for (let i = 0; i < 200 && !existsSync(portFile); i++) await sleep(50);
  const port = readFileSync(portFile, 'utf8').split('\n')[0];
  const targets = await (await fetch(`http://127.0.0.1:${port}/json`)).json();
  const ws = new WebSocket(targets.find((t) => t.type === 'page').webSocketDebuggerUrl);
  await new Promise((r, j) => { ws.onopen = r; ws.onerror = j; });
  let nextId = 0;
  const pending = new Map();
  const logs = [];
  const listeners = [];
  ws.onmessage = (m) => {
    const d = JSON.parse(m.data);
    for (const [method, fn] of listeners) if (d.method === method) fn(d.params);
    if (d.id && pending.has(d.id)) {
      const { resolve: ok, reject } = pending.get(d.id);
      pending.delete(d.id);
      d.error ? reject(new Error(`${d.error.message}`)) : ok(d.result);
    } else if (d.method === 'Runtime.exceptionThrown') {
      logs.push(`exception: ${d.params.exceptionDetails.exception?.description ?? d.params.exceptionDetails.text}`);
    } else if (d.method === 'Runtime.consoleAPICalled' && d.params.type === 'error') {
      logs.push(`console.error: ${d.params.args.map((a) => a.value ?? a.description).join(' ')}`);
    }
  };
  const send = (method, params = {}) => new Promise((ok, reject) => {
    const id = ++nextId;
    pending.set(id, { resolve: ok, reject });
    ws.send(JSON.stringify({ id, method, params }));
  });
  await send('Runtime.enable');
  await send('Page.enable');
  // Pin the CSS viewport to the native window size (the headless window includes no chrome,
  // but its size is not guaranteed to equal the viewport).
  await send('Emulation.setDeviceMetricsOverride', {
    width: WINDOW.width, height: WINDOW.height, deviceScaleFactor: SCALE, mobile: false,
  });
  return {
    send,
    logs,
    /** Calls `fn(params)` for every CDP event named `method`. */
    on(method, fn) {
      listeners.push([method, fn]);
    },
    async close() {
      ws.close();
      const exited = new Promise((r) => proc.once('exit', r));
      proc.kill();
      await exited;
      rmSync(profile, { recursive: true, force: true, maxRetries: 5, retryDelay: 200 });
    },
  };
}

export async function evaluate(cdp, expression) {
  const r = await cdp.send('Runtime.evaluate', { expression, returnByValue: true });
  return r.result.value;
}

export async function waitFor(cdp, expression, timeoutMs = 30_000) {
  const end = Date.now() + timeoutMs;
  while (Date.now() < end) {
    if (await evaluate(cdp, expression)) return;
    await sleep(100);
  }
  throw new Error(`timed out waiting for ${expression}`);
}

const KEY_NAMES = {
  enter: ['Enter', 'Enter', 13, '\r'], escape: ['Escape', 'Escape', 27], tab: ['Tab', 'Tab', 9],
  backspace: ['Backspace', 'Backspace', 8], delete: ['Delete', 'Delete', 46],
  up: ['ArrowUp', 'ArrowUp', 38], down: ['ArrowDown', 'ArrowDown', 40],
  left: ['ArrowLeft', 'ArrowLeft', 37], right: ['ArrowRight', 'ArrowRight', 39],
  space: [' ', 'Space', 32, ' '], home: ['Home', 'Home', 36], end: ['End', 'End', 35],
};

async function pressKey(cdp, combo) {
  const parts = combo.split('-');
  const name = parts.pop();
  let modifiers = 0;
  for (const m of parts) modifiers |= { alt: 1, ctrl: 2, cmd: 4, shift: 8 }[m] ?? 0;
  let [key, code, vk, text] = KEY_NAMES[name] ?? [];
  if (!key) {
    key = name.length === 1 && modifiers & 8 ? name.toUpperCase() : name;
    code = /^[a-z]$/.test(name) ? `Key${name.toUpperCase()}` : /^[0-9]$/.test(name) ? `Digit${name}` : name;
    vk = name.toUpperCase().charCodeAt(0);
    text = key;
  }
  const typed = modifiers & 7 ? undefined : text;
  await cdp.send('Input.dispatchKeyEvent', {
    type: typed ? 'keyDown' : 'rawKeyDown', modifiers, key, code,
    windowsVirtualKeyCode: vk, nativeVirtualKeyCode: vk, text: typed, unmodifiedText: typed,
  });
  await cdp.send('Input.dispatchKeyEvent', { type: 'keyUp', modifiers, key, code, windowsVirtualKeyCode: vk, nativeVirtualKeyCode: vk });
}

async function typeSymbol(cdp, ch) {
  await cdp.send('Input.dispatchKeyEvent', { type: 'keyDown', key: ch, text: ch, unmodifiedText: ch });
  await cdp.send('Input.dispatchKeyEvent', { type: 'keyUp', key: ch });
}

export async function runWebStep(cdp, step) {
  const i = step.indexOf(':');
  const kind = i < 0 ? step : step.slice(0, i);
  const arg = i < 0 ? '' : step.slice(i + 1);
  if (kind === 'click') {
    const [x, y] = arg.split(',').map(Number);
    await cdp.send('Input.dispatchMouseEvent', { type: 'mouseMoved', x, y });
    await cdp.send('Input.dispatchMouseEvent', { type: 'mousePressed', x, y, button: 'left', buttons: 1, clickCount: 1 });
    await cdp.send('Input.dispatchMouseEvent', { type: 'mouseReleased', x, y, button: 'left', buttons: 0, clickCount: 1 });
    await sleep(250);
  } else if (kind === 'keys') {
    for (const k of arg.split(/\s+/).filter(Boolean)) {
      await pressKey(cdp, k);
      await sleep(90);
    }
  } else if (kind === 'type') {
    for (const ch of arg) {
      // ASCII goes through real key events (like a physical keyboard); anything else is
      // committed through the IME path.
      if (ch === ' ') await pressKey(cdp, 'space');
      else if (/^[a-z0-9]$/.test(ch)) await pressKey(cdp, ch);
      else if (/^[A-Z]$/.test(ch)) await pressKey(cdp, `shift-${ch.toLowerCase()}`);
      else if (/^[ -~]$/.test(ch)) await typeSymbol(cdp, ch);
      else await cdp.send('Input.insertText', { text: ch });
    }
    await sleep(150);
  } else if (kind === 'wait') {
    await sleep(Number(arg) || 300);
  } else throw new Error(`unknown step ${step}`);
}

