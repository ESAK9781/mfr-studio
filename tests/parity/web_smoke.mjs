#!/usr/bin/env node
// End-to-end checks of the *production* web build (crates/mfr-web/dist): real localStorage
// persistence, first-run flow, .mfr download / upload and PDF export, in headless Chrome.
//
//   scripts/build_web.sh && node tests/parity/web_smoke.mjs

import { existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

import { evaluate, launchChrome, runWebStep, serve, sleep, waitFor } from './browser.mjs';

const ROOT = resolve(dirname(fileURLToPath(import.meta.url)), '../..');
const DIST = join(ROOT, 'crates/mfr-web/dist');
const WINDOW = { width: 1280, height: 820 };

const failures = [];
function check(ok, what) {
  console.log(`${ok ? 'ok  ' : 'FAIL'} ${what}`);
  if (!ok) failures.push(what);
}

const storage = (cdp, key) => evaluate(cdp, `localStorage.getItem(${JSON.stringify(key)})`);
const docCount = async (cdp) => JSON.parse((await storage(cdp, 'mfr.documents')) ?? '[]').length;

async function waitForFile(dir, suffix, timeoutMs = 10_000) {
  const end = Date.now() + timeoutMs;
  while (Date.now() < end) {
    const f = readdirSync(dir).find((n) => n.endsWith(suffix));
    if (f) {
      await sleep(300);
      return join(dir, f);
    }
    await sleep(100);
  }
  return null;
}

async function main() {
  // MFR_WEB_URL=https://esak9781.github.io/mfr-studio/app/ checks a deployed build instead.
  const remote = process.env.MFR_WEB_URL;
  if (!remote && !existsSync(join(DIST, 'index.html'))) throw new Error('run scripts/build_web.sh first');
  const server = remote ? null : await serve(DIST);
  const url = remote ?? `http://127.0.0.1:${server.address().port}/index.html`;
  const cdp = await launchChrome(WINDOW);
  mkdirSync(join(ROOT, 'tests/parity/out'), { recursive: true });
  const downloads = mkdtempSync(join(tmpdir(), 'mfr-web-downloads-'));
  try {
    await cdp.send('Browser.setDownloadBehavior', { behavior: 'allow', downloadPath: downloads });
    const boot = async () => {
      await cdp.send('Page.navigate', { url });
      await waitFor(cdp, "!!document.querySelector('body > canvas') && !document.getElementById('mfr-loading')", 60_000);
      await sleep(2500);
    };

    // 1. First run: empty storage, wizard pending, starter document saved.
    await boot();
    check((await storage(cdp, 'mfr.schema')) === '3', 'first run initializes localStorage (schema 3)');
    check((await storage(cdp, 'mfr.settings')) === null, 'no settings saved before setup (wizard pending)');
    const shot = await cdp.send('Page.captureScreenshot', { format: 'png' });
    writeFileSync(join(ROOT, 'tests/parity/out/web-smoke-first-run.png'), Buffer.from(shot.data, 'base64'));

    // 2. "Set up later" persists.
    await runWebStep(cdp, 'click:311,608');
    await sleep(500);
    check(((await storage(cdp, 'mfr.settings')) ?? '').includes('"Deferred"'), '"Set up later" is saved');

    // 3. Reload keeps everything and does not duplicate the starter document.
    const before = await docCount(cdp);
    await boot();
    check(((await storage(cdp, 'mfr.settings')) ?? '').includes('"Deferred"'), 'setup choice survives a reload');
    check((await docCount(cdp)) === before, `reload keeps the library at ${before} document(s)`);

    // 4. New blank memo, then Save As .mfr downloads a valid envelope.
    await runWebStep(cdp, 'click:1085,174');
    await sleep(500);
    await runWebStep(cdp, 'keys:cmd-shift-s');
    const mfr = await waitForFile(downloads, '.mfr');
    check(!!mfr, 'Save As .mfr downloads a file');
    let envelope = null;
    try {
      envelope = JSON.parse(readFileSync(mfr, 'utf8'));
    } catch {}
    check(!!envelope?.document?.id, 'downloaded .mfr is a valid envelope');

    // 5. Open .mfr uploads through the browser file picker into the library.
    if (envelope) {
      envelope.document.id = '11111111-2222-4333-8444-555555555555';
      envelope.document.subject = 'Uploaded Through the Browser';
      const upload = join(downloads, 'upload.mfr');
      writeFileSync(upload, JSON.stringify(envelope));
      await cdp.send('Page.setInterceptFileChooserDialog', { enabled: true });
      cdp.on('Page.fileChooserOpened', (p) => {
        cdp.send('DOM.setFileInputFiles', { files: [upload], backendNodeId: p.backendNodeId });
      });
      await runWebStep(cdp, 'keys:cmd-o');
      await sleep(1500);
      const docs = (await storage(cdp, 'mfr.documents')) ?? '';
      check(docs.includes('Uploaded Through the Browser'), 'Open .mfr imports the uploaded file');
    }

    // 6. Export -> PDF download.
    await runWebStep(cdp, 'keys:cmd-e');
    await sleep(500);
    const exportShot = await cdp.send('Page.captureScreenshot', { format: 'png' });
    writeFileSync(join(ROOT, 'tests/parity/out/web-smoke-export.png'), Buffer.from(exportShot.data, 'base64'));
    await runWebStep(cdp, 'keys:enter');
    const pdf = await waitForFile(downloads, '.pdf');
    check(!!pdf && readFileSync(pdf).subarray(0, 5).toString() === '%PDF-', 'Export downloads a PDF');

    check(cdp.logs.length === 0, `no browser errors${cdp.logs.length ? `: ${cdp.logs.join(' | ')}` : ''}`);
  } finally {
    await cdp.close();
    server?.close();
    rmSync(downloads, { recursive: true, force: true });
  }
  console.log(failures.length ? `\n${failures.length} check(s) failed` : '\nAll web smoke checks passed');
  process.exit(failures.length ? 1 : 0);
}

main().catch((err) => {
  console.error(err);
  process.exit(1);
});
