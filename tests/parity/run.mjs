#!/usr/bin/env node
// Native ↔ web parity suite for MFR Studio. No npm dependencies (Node >= 22, Google Chrome).
//
//   node tests/parity/run.mjs                 # build both, run every scenario
//   node tests/parity/run.mjs --no-build      # reuse existing builds
//   node tests/parity/run.mjs setup landing   # only scenarios whose name contains a filter
//   node tests/parity/run.mjs --fonts=system  # native keeps system fonts (looser visual check)
//
// Each scenario (scenarios.mjs) drives both apps from the same in-memory fixture library into
// the same state: named states (`parity::apply_states`), then scripted input steps. The native
// app runs through the offscreen screenshot harness (synthetic GPUI events); the web app runs
// in headless Chrome over the DevTools protocol (real browser mouse / keyboard / IME input).
//
// Checks per scenario:
//   * behavior: the JSON state dumps (`parity::dump`) must be identical after normalizing ids
//     and timestamps (document, settings, people, layout, rendered text positions, lint
//     results, open overlays, wizard step, theme);
//   * appearance: screenshots are compared in 8x8 device-pixel blocks; the share of blocks
//     whose mean color differs by more than BLOCK_DELTA must stay under the threshold.
//     By default the native build renders with the web build's embedded fonts
//     (MFR_PARITY_FONTS=embedded) so the comparison can be strict.
// Side-by-side native | web | diff images are written to tests/parity/out/.

import { spawnSync } from 'node:child_process';
import { existsSync, mkdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

import { decodePng, encodePng } from './png.mjs';
import { evaluate, launchChrome, runWebStep, serve, sleep, waitFor } from './browser.mjs';
import { SCENARIOS, WINDOW } from './scenarios.mjs';

const ROOT = resolve(dirname(fileURLToPath(import.meta.url)), '../..');
const OUT = join(ROOT, 'tests/parity/out');
const DIST = join(ROOT, 'crates/mfr-web/dist-parity');
const NATIVE_BIN = join(ROOT, 'target/debug/mfr-app');
const BLOCK = 8;
const BLOCK_DELTA = 24;

const args = process.argv.slice(2);
const noBuild = args.includes('--no-build');
const systemFonts = args.includes('--fonts=system');
const filters = args.filter((a) => !a.startsWith('--'));
// Share of 8x8 blocks allowed to differ. System fonts (SF / Times New Roman natively vs. the
// embedded Plex / Liberation faces on the web) legitimately change glyph shapes.
const MAX_DIFF = systemFonts ? 0.2 : 0.03;

function run(cmd, argv, opts = {}) {
  const r = spawnSync(cmd, argv, { cwd: ROOT, stdio: 'inherit', ...opts });
  if (r.status !== 0) throw new Error(`${cmd} ${argv.join(' ')} failed`);
}

// ------------------------------------------------------------------------------------------
// Native side
// ------------------------------------------------------------------------------------------

function runNative(sc, pngPath, dumpPath) {
  const env = {
    ...process.env,
    MFR_SCREENSHOT: pngPath,
    MFR_SCREENSHOT_DUMP: dumpPath,
    MFR_SCREENSHOT_STATE: sc.state ?? '',
    MFR_SCREENSHOT_STEPS: (sc.steps ?? []).join('|'),
    MFR_SCREENSHOT_SIZE: `${WINDOW.width}x${WINDOW.height}`,
  };
  if (!systemFonts) env.MFR_PARITY_FONTS = 'embedded';
  const r = spawnSync(NATIVE_BIN, [], { env, cwd: ROOT, encoding: 'utf8', timeout: 120_000 });
  if (!existsSync(pngPath) || !existsSync(dumpPath)) {
    throw new Error(`native run produced no output:\n${r.stderr}`);
  }
}

// ------------------------------------------------------------------------------------------
// Web side: static server + Chrome DevTools protocol
// ------------------------------------------------------------------------------------------

async function runWeb(cdp, baseUrl, sc, pngPath, dumpPath) {
  const url = `${baseUrl}/index.html?state=${encodeURIComponent(sc.state ?? '')}`;
  await cdp.send('Page.navigate', { url });
  await waitFor(cdp, 'window.__mfrParityReady === true', 60_000);
  await sleep(600);
  for (const step of sc.steps ?? []) await runWebStep(cdp, step);
  await sleep(1300);
  const dump = await evaluate(cdp, 'window.__mfrParity');
  writeFileSync(dumpPath, dump);
  const shot = await cdp.send('Page.captureScreenshot', { format: 'png' });
  writeFileSync(pngPath, Buffer.from(shot.data, 'base64'));
}

// ------------------------------------------------------------------------------------------
// Comparison
// ------------------------------------------------------------------------------------------

const UUID = /[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}/g;
const TIMESTAMP = /\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(\.\d+)?(Z|[+-]\d{2}:\d{2})/g;

function normalize(json) {
  const ids = new Map();
  const text = json
    .replace(UUID, (id) => {
      if (!ids.has(id)) ids.set(id, `<id${ids.size}>`);
      return ids.get(id);
    })
    .replace(TIMESTAMP, '<time>');
  return JSON.parse(text);
}

function diffJson(a, b, path = '$', out = []) {
  if (out.length >= 12) return out;
  if (typeof a !== typeof b || Array.isArray(a) !== Array.isArray(b) || (a === null) !== (b === null)) {
    out.push(`${path}: native=${JSON.stringify(a)?.slice(0, 120)} web=${JSON.stringify(b)?.slice(0, 120)}`);
  } else if (a && typeof a === 'object') {
    const keys = new Set([...Object.keys(a), ...Object.keys(b)]);
    for (const k of keys) diffJson(a[k], b[k], Array.isArray(a) ? `${path}[${k}]` : `${path}.${k}`, out);
  } else if (a !== b) {
    out.push(`${path}: native=${JSON.stringify(a)?.slice(0, 120)} web=${JSON.stringify(b)?.slice(0, 120)}`);
  }
  return out;
}

function compareImages(nativePng, webPng, outPath) {
  const a = decodePng(readFileSync(nativePng));
  const b = decodePng(readFileSync(webPng));
  const width = Math.min(a.width, b.width);
  const height = Math.min(a.height, b.height);
  const bw = Math.floor(width / BLOCK), bh = Math.floor(height / BLOCK);
  const heat = new Uint8Array(width * height * 4);
  let bad = 0;
  for (let by = 0; by < bh; by++) {
    for (let bx = 0; bx < bw; bx++) {
      const sa = [0, 0, 0], sb = [0, 0, 0];
      for (let y = by * BLOCK; y < (by + 1) * BLOCK; y++) {
        for (let x = bx * BLOCK; x < (bx + 1) * BLOCK; x++) {
          const ia = (y * a.width + x) * 4, ib = (y * b.width + x) * 4;
          for (let c = 0; c < 3; c++) { sa[c] += a.data[ia + c]; sb[c] += b.data[ib + c]; }
        }
      }
      const n = BLOCK * BLOCK;
      const delta = Math.max(...[0, 1, 2].map((c) => Math.abs(sa[c] - sb[c]) / n));
      if (delta > BLOCK_DELTA) bad++;
      for (let y = by * BLOCK; y < (by + 1) * BLOCK; y++) {
        for (let x = bx * BLOCK; x < (bx + 1) * BLOCK; x++) {
          const o = (y * width + x) * 4;
          const g = (a.data[(y * a.width + x) * 4] * 0.3) | 0;
          heat[o] = delta > BLOCK_DELTA ? 255 : g; heat[o + 1] = g; heat[o + 2] = g; heat[o + 3] = 255;
        }
      }
    }
  }
  // native | web | diff, side by side at half resolution.
  const W = Math.floor(width / 2), H = Math.floor(height / 2);
  const sheet = new Uint8Array(W * 3 * H * 4);
  const panels = [[a.data, a.width], [b.data, b.width], [heat, width]];
  panels.forEach(([src, sw], p) => {
    for (let y = 0; y < H; y++) {
      for (let x = 0; x < W; x++) {
        const si = (y * 2 * sw + x * 2) * 4, di = (y * W * 3 + p * W + x) * 4;
        sheet[di] = src[si]; sheet[di + 1] = src[si + 1]; sheet[di + 2] = src[si + 2]; sheet[di + 3] = 255;
      }
    }
  });
  writeFileSync(outPath, encodePng({ width: W * 3, height: H, data: sheet }));
  return {
    ratio: bad / (bw * bh),
    sizeMismatch: a.width !== b.width || a.height !== b.height ? `${a.width}x${a.height} vs ${b.width}x${b.height}` : null,
  };
}

// ------------------------------------------------------------------------------------------

async function main() {
  const scenarios = SCENARIOS.filter((s) => !filters.length || filters.some((f) => s.name.includes(f)));
  if (!noBuild) {
    run('cargo', ['build', '-p', 'mfr-app', '--features', 'screenshot']);
    run('scripts/build_web.sh', ['--parity']);
  }
  rmSync(OUT, { recursive: true, force: true });
  mkdirSync(OUT, { recursive: true });
  const server = await serve(DIST);
  const baseUrl = `http://127.0.0.1:${server.address().port}`;
  const cdp = await launchChrome(WINDOW);
  const results = [];
  try {
    for (const sc of scenarios) {
      const base = join(OUT, sc.name);
      const r = { name: sc.name, problems: [], notes: [] };
      try {
        runNative(sc, `${base}.native.png`, `${base}.native.json`);
        cdp.logs.length = 0;
        await runWeb(cdp, baseUrl, sc, `${base}.web.png`, `${base}.web.json`);
        for (const log of cdp.logs) r.problems.push(`web ${log}`);
        const diffs = diffJson(
          normalize(readFileSync(`${base}.native.json`, 'utf8')),
          normalize(readFileSync(`${base}.web.json`, 'utf8')),
        );
        for (const d of diffs) r.problems.push(`state ${d}`);
        for (const check of sc.expect ?? []) {
          const dump = JSON.parse(readFileSync(`${base}.web.json`, 'utf8'));
          const msg = check(dump);
          if (msg) r.problems.push(`expectation: ${msg}`);
        }
        const img = compareImages(`${base}.native.png`, `${base}.web.png`, `${base}.diff.png`);
        r.visual = img.ratio;
        if (img.sizeMismatch) r.problems.push(`screenshot size ${img.sizeMismatch}`);
        const limit = sc.maxVisualDiff ?? MAX_DIFF;
        if (img.ratio > limit) {
          (sc.knownVisualDifference ? r.notes : r.problems).push(
            `visual diff ${(img.ratio * 100).toFixed(2)}% > ${(limit * 100).toFixed(1)}%` +
              (sc.knownVisualDifference ? ` (expected: ${sc.knownVisualDifference})` : ''),
          );
        }
      } catch (err) {
        r.problems.push(String(err.message ?? err));
      }
      results.push(r);
      const status = r.problems.length ? 'FAIL' : 'ok  ';
      const vis = r.visual === undefined ? '' : ` visual ${(r.visual * 100).toFixed(2)}%`;
      console.log(`${status} ${sc.name}${vis}`);
      for (const p of [...r.problems, ...r.notes]) console.log(`       ${p}`);
    }
  } finally {
    await cdp.close();
    server.close();
  }
  const failed = results.filter((r) => r.problems.length);
  console.log(`\n${results.length - failed.length}/${results.length} scenarios match (${systemFonts ? 'system' : 'embedded'} fonts). Images: ${OUT}`);
  process.exit(failed.length ? 1 : 0);
}

main().catch((err) => {
  console.error(err);
  process.exit(1);
});
