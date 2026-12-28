// Temporary: what other browsers can do, and how the app looks in them.
import { spawn } from 'node:child_process';
import { mkdirSync } from 'node:fs';
import { chromium, firefox, webkit, devices } from 'playwright-core';
const [engine, out] = process.argv.slice(2);
mkdirSync(out, { recursive: true });
const server = spawn(process.execPath, ['node_modules/vite/bin/vite.js', 'preview', '--port', '4190', '--strictPort'], { stdio: 'pipe' });
await new Promise((r) => server.stdout.on('data', (d) => d.toString().includes('localhost') && r()));
const HOME = 'http://localhost:4190/';
const browser = await { chromium, firefox, webkit }[engine].launch(engine === 'chromium' ? { channel: 'chrome' } : {});
const phone = engine === 'webkit' ? devices['iPhone 15'] : { viewport: { width: 390, height: 664 }, deviceScaleFactor: 2 };
const listen = (p, name) => {
  p.on('pageerror', (e) => console.log(`[${name}] PAGE ERROR`, e.message.slice(0, 300)));
  p.on('console', (m) => ['error', 'warning'].includes(m.type()) && console.log(`[${name}] ${m.type()}:`, m.text().slice(0, 300)));
};
const open = async (name, scheme, query) => {
  const context = await browser.newContext({ ...phone, colorScheme: scheme, serviceWorkers: 'block' });
  const page = await context.newPage();
  listen(page, name);
  await page.goto(HOME + query);
  await page.waitForSelector('#app[data-items]', { timeout: 15000 });
  return page;
};
const shot = (p, name) => p.screenshot({ path: `${out}/${engine}-${name}.png` });
const says = (p, words, ms = 30000) => p.waitForFunction((w) => document.querySelector('#headline').textContent === w, words, { timeout: ms, polling: 100 });
const jobs = {
  async facts() {
    const p = await open('facts', 'dark', '');
    console.log('facts', JSON.stringify(await p.evaluate(() => ({
      ua: navigator.userAgent, secure: isSecureContext, media: Boolean(navigator.mediaDevices?.getUserMedia), ac: typeof AudioContext,
      worklet: typeof AudioWorkletNode, gl: Boolean(document.createElement('canvas').getContext('webgl2')), sw: 'serviceWorker' in navigator,
      bc: typeof BroadcastChannel, lock: 'wakeLock' in navigator, session: 'audioSession' in navigator, off: typeof OffscreenCanvas,
      dest: typeof MediaStreamAudioDestinationNode, src: typeof MediaStreamAudioSourceNode, dpr: devicePixelRatio, size: [innerWidth, innerHeight],
    }))));
    await p.evaluate(() => {
      addEventListener('click', async () => {
        const log = (window.probe = {});
        try {
          const c = new AudioContext();
          await Promise.race([c.resume(), new Promise((r) => setTimeout(r, 1500))]);
          const from = c.currentTime;
          await new Promise((r) => setTimeout(r, 1000));
          Object.assign(log, { state: c.state, rate: c.sampleRate, ran: c.currentTime - from });
          const d = new AudioContext();
          const out = c.createMediaStreamDestination();
          const tone = new OscillatorNode(c, { frequency: 3000 });
          tone.connect(out); tone.start();
          const ear = new AnalyserNode(d, { fftSize: 2048 });
          d.createMediaStreamSource(out.stream).connect(ear);
          await d.resume();
          await new Promise((r) => setTimeout(r, 800));
          const heard = new Float32Array(1024);
          ear.getFloatFrequencyData(heard);
          log.loudest = [Math.round((heard.indexOf(Math.max(...heard)) * d.sampleRate) / 2048), Math.max(...heard)];
        } catch (e) { log.error = String(e); }
        log.done = true;
      }, { once: true });
    });
    await p.mouse.click(5, 5);
    await p.waitForFunction(() => window.probe?.done, null, { timeout: 15000 }).catch(() => {});
    console.log('sound', JSON.stringify(await p.evaluate(() => window.probe)));
  },
  async start() { for (const s of ['dark', 'light']) { const p = await open('start', s, ''); await p.waitForTimeout(900); await shot(p, `start-${s}`); } },
  async sheets() {
    for (const s of ['dark', 'light']) {
      const p = await open('sheets', s, `?air=${Math.random()}&on`);
      await says(p, 'Listening');
      await p.click('#invite'); await p.waitForTimeout(500); await shot(p, `invite-${s}`);
      await p.click('#invite-sheet [data-close]'); await p.click('#options'); await p.waitForTimeout(500); await shot(p, `options-${s}`);
    }
  },
  async photo() {
    const room = Math.random();
    const context = await browser.newContext({ ...phone, colorScheme: 'dark', serviceWorkers: 'block' });
    const [a, b] = [await context.newPage(), await context.newPage()];
    for (const [p, name] of [[a, 'photo a'], [b, 'photo b']]) { listen(p, name); await p.goto(`${HOME}?air=${room}&on`); }
    await says(b, 'Listening');
    let t = Date.now();
    await a.fill('#text', 'Landed! Gate B12: https://example.com/map'); await a.click('#send');
    await says(b, 'Received'); console.log('message', Date.now() - t, 'ms');
    await says(b, 'Listening');
    const picture = await a.evaluate(async () => {
      const c = Object.assign(document.createElement('canvas'), { width: 1600, height: 1200 });
      const g = c.getContext('2d');
      const sky = g.createLinearGradient(0, 0, 0, 1200);
      for (const [at, colour] of [[0, '#123'], [0.6, '#f73'], [1, '#210']]) sky.addColorStop(at, colour);
      g.fillStyle = sky; g.fillRect(0, 0, 1600, 1200);
      for (let i = 0; i < 400; i++) { g.fillStyle = `hsl(${i * 7} 70% 50% / .5)`; g.beginPath(); g.arc((i * 397) % 1600, (i * 211) % 1200, 10 + (i % 50), 0, 7); g.fill(); }
      return c.toDataURL('image/jpeg', 0.95).split(',')[1];
    });
    await a.setInputFiles('#files', { name: 'evening.jpg', mimeType: 'image/jpeg', buffer: Buffer.from(picture, 'base64') });
    await a.waitForSelector('.piece canvas'); await a.waitForTimeout(2500); await shot(a, 'tray');
    t = Date.now();
    await a.click('#send');
    await b.waitForSelector('.item .face img', { timeout: 30000 }); console.log('first glimpse', Date.now() - t, 'ms');
    await b.waitForTimeout(800); await Promise.all([shot(a, 'sending'), shot(b, 'receiving')]);
    await says(b, 'Received'); console.log('photo', Date.now() - t, 'ms;', await b.textContent('#detail'));
    await b.waitForTimeout(700); await shot(b, 'received');
    await b.click('.item .face'); await b.waitForTimeout(700); await shot(b, 'viewer');
  },
  async demo() {
    const context = await browser.newContext({ viewport: { width: 1000, height: 820 }, colorScheme: 'dark', serviceWorkers: 'block' });
    const p = await context.newPage(); listen(p, 'demo');
    await p.goto(`${HOME}demo.html`); await p.waitForTimeout(4000); await shot(p, 'demo');
  },
};
for (const [name, job] of Object.entries(jobs)) await job().catch((e) => console.log(name, 'FAILED', e.message.split('\n').slice(0, 3).join(' ')));
await browser.close();
server.kill();
process.exit(0);
