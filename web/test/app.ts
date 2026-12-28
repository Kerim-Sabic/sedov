/**
 * The built app, used the way people do: two pages that hear each other
 * through real Web Audio, with their loudspeakers and microphones joined by a
 * simulated room. Nothing is audible.
 *
 * Run `cargo build --release` and `npm run build` first, then:
 * node test/app.ts [part of the name of one test]
 *
 * This takes Chrome, or Edge where there is none. For the others, run
 * `npx playwright-core install firefox webkit` once and set ENGINE to one of them.
 */
import { execFileSync, spawn } from 'node:child_process';
import { randomBytes } from 'node:crypto';
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { chromium, firefox, webkit, type Browser, type Frame, type Page } from 'playwright-core';

const PORT = 4179;
const HOME = `http://localhost:${PORT}/`;

/** Runs in every frame before the app does. */
function plumbing(): void {
  type Room = { ear(who: string): MediaStream; mouth(who: string, sound: MediaStream): void };
  const w = window as unknown as { room?: Room; name: string };
  if (window === window.top) {
    // The air: what one phone plays reaches the other, quieter and with noise.
    let ctx: AudioContext | null = null;
    const ears = new Map<string, MediaStreamAudioDestinationNode>();
    const air = () => (ctx ??= new AudioContext());
    const ear = (who: string) => {
      let e = ears.get(who);
      if (!e) {
        e = air().createMediaStreamDestination();
        const hiss = air().createBuffer(1, 48000, 48000);
        const noise = hiss.getChannelData(0);
        for (let i = 0; i < noise.length; i++) noise[i] = (Math.random() - 0.5) * 0.0015;
        const source = new AudioBufferSourceNode(air(), { buffer: hiss, loop: true });
        source.connect(e);
        source.start();
        ears.set(who, e);
      }
      return e;
    };
    w.room = {
      ear: (who) => new MediaStream(ear(who).stream.getTracks().map((t) => t.clone())),
      mouth: (who, sound) => {
        const source = air().createMediaStreamSource(sound);
        for (const [delay, gain] of [[0.004, 0.25], [0.0121, 0.07], [0.019, 0.04]]) {
          source
            .connect(new DelayNode(air(), { delayTime: delay }))
            .connect(new GainNode(air(), { gain }))
            .connect(ear(who === 'a' ? 'b' : 'a'));
        }
      },
    };
    return;
  }
  const room = (window.parent as unknown as { room: Room }).room;
  const denied = new URLSearchParams(location.search).has('denied');
  navigator.mediaDevices.getUserMedia = async () => {
    if (denied) throw new DOMException('Not today', 'NotAllowedError');
    return room.ear(w.name);
  };
  const connect = AudioNode.prototype.connect;
  const mouths = new WeakMap<BaseAudioContext, MediaStreamAudioDestinationNode>();
  AudioNode.prototype.connect = function (this: AudioNode, to: AudioNode | AudioParam, ...rest: number[]) {
    if (to !== this.context.destination) return connect.apply(this, [to, ...rest] as never);
    let mouth = mouths.get(this.context);
    if (!mouth) {
      mouth = (this.context as AudioContext).createMediaStreamDestination();
      mouths.set(this.context, mouth);
      room.mouth(w.name, mouth.stream);
    }
    return connect.apply(this, [mouth] as never);
  } as typeof connect;
}

interface Two {
  page: Page;
  a: Frame;
  b: Frame;
  problems: string[];
}

async function two(browser: Browser, options = { a: '', b: '' }): Promise<Two> {
  const context = await browser.newContext({ viewport: { width: 800, height: 800 }, acceptDownloads: true, serviceWorkers: 'block' });
  const page = await context.newPage();
  const problems: string[] = [];
  page.on('pageerror', (e) => problems.push(e.message));
  page.on('console', (m) => m.type() === 'error' && problems.push(m.text()));
  await page.addInitScript(plumbing);
  await page.route('**/two.html', (route) =>
    route.fulfill({
      contentType: 'text/html',
      body: `<body style="margin:0;display:flex">${(['a', 'b'] as const)
        .map((n) => `<iframe name="${n}" src="./${options[n]}" allow="microphone" style="width:390px;height:780px;border:0"></iframe>`)
        .join('')}`,
    }),
  );
  await page.goto(`${HOME}two.html`);
  const [a, b] = ['a', 'b'].map((name) => page.frame({ name })!);
  for (const f of [a, b]) {
    await f.waitForSelector('#app[data-items]');
    await f.click('#mirror');
    await f.waitForSelector('#app[data-power=on]');
  }
  return { page, a, b, problems };
}

const headline = (f: Frame, says: string, timeout = 30_000) =>
  f.waitForFunction((s) => document.getElementById('headline')!.textContent === s, says, { timeout, polling: 50 });
const say = async (f: Frame, words: string) => {
  await f.fill('#text', words);
  await f.click('#send');
};
function must(ok: unknown, what: string): asserts ok {
  if (!ok) throw new Error(what);
}

const tests: Record<string, (browser: Browser) => Promise<string>> = {
  async 'a message, and an answer'(browser) {
    const { page, a, b, problems } = await two(browser);
    const words = 'Čekam te na mostu u 8. Bring the maps: https://example.com/a?b=1 <b>not bold</b>';
    const start = Date.now();
    await say(a, words);
    await headline(b, 'Received');
    const took = Date.now() - start;
    must((await b.textContent('.said')) === words, 'the message changed on the way');
    must((await b.getAttribute('.said a', 'href')) === 'https://example.com/a?b=1', 'the link is wrong');
    must((await b.$('.said b')) === null, 'the message was treated as a page');
    await headline(a, 'Delivered');
    await say(b, 'On my way');
    await headline(a, 'Received');
    must((await a.textContent('.item.in .said')) === 'On my way', 'the answer changed on the way');
    must(!problems.length, problems.join('; '));
    await page.context().close();
    return `${took} ms from tap to text`;
  },

  async 'a file, byte for byte'(browser) {
    const { page, a, b, problems } = await two(browser);
    const buffer = randomBytes(30_000);
    await a.setInputFiles('#files', { name: 'keys & notes.bin', mimeType: 'application/octet-stream', buffer });
    await a.waitForSelector('.piece.file button');
    const start = Date.now();
    await a.click('#send');
    await headline(b, 'Received', 60_000);
    const took = Date.now() - start;
    const [download] = await Promise.all([page.waitForEvent('download'), b.click('.item button[title=Save]')]);
    must(download.suggestedFilename() === 'keys & notes.bin' || download.suggestedFilename() === 'keys _ notes.bin', `saved as ${download.suggestedFilename()}`);
    const chunks: Buffer[] = [];
    for await (const chunk of await download.createReadStream()) chunks.push(chunk as Buffer);
    must(Buffer.concat(chunks).equals(buffer), 'the file changed on the way');
    must(!problems.length, problems.join('; '));
    await page.context().close();
    return `30 KB in ${(took / 1000).toFixed(1)} s`;
  },

  async 'a photo, visible before all of it is there'(browser) {
    const { page, a, b, problems } = await two(browser);
    const photo = await a.evaluate(async () => {
      const c = new OffscreenCanvas(1600, 1200);
      const g = c.getContext('2d')!;
      const sky = g.createLinearGradient(0, 0, 0, 1200);
      for (const [at, colour] of [[0, '#123'], [0.6, '#f73'], [1, '#210']] as const) sky.addColorStop(at, colour);
      g.fillStyle = sky;
      g.fillRect(0, 0, 1600, 1200);
      for (let i = 0; i < 400; i++) {
        g.fillStyle = `hsl(${i * 7} 70% 50% / .5)`;
        g.beginPath();
        g.arc((i * 397) % 1600, (i * 211) % 1200, 10 + (i % 50), 0, 7);
        g.fill();
      }
      return [...new Uint8Array(await (await c.convertToBlob({ type: 'image/jpeg', quality: 0.95 })).arrayBuffer())];
    });
    await a.setInputFiles('#files', { name: 'evening.jpg', mimeType: 'image/jpeg', buffer: Buffer.from(photo) });
    await a.waitForSelector('.piece canvas');
    const start = Date.now();
    await a.click('#send');
    await b.waitForSelector('.item .face img', { timeout: 30_000 });
    const early = Date.now() - start;
    must((await b.textContent('#headline')) !== 'Received', 'the picture only showed at the end');
    await headline(b, 'Received');
    const took = Date.now() - start;
    await b.click('.item .face');
    const seen = await b.waitForFunction(() => {
      const image = document.getElementById('viewed') as HTMLImageElement;
      return image.naturalWidth > 0 && [image.naturalWidth, image.naturalHeight];
    });
    must(String(await seen.jsonValue()) === '1280,960', `arrived as ${await seen.jsonValue()}`);
    must(!problems.length, problems.join('; '));
    await page.context().close();
    return `first glimpse after ${(early / 1000).toFixed(1)} s, all of it after ${(took / 1000).toFixed(1)} s`;
  },

  async 'to everyone, and to a phone that may not listen'(browser) {
    const { page, a, b, problems } = await two(browser, { a: '?denied', b: '' });
    await headline(a, 'This phone cannot hear', 5000);
    await say(a, 'I can only talk');
    await headline(b, 'Received');
    await headline(a, 'Played');
    must((await b.textContent('.said')) === 'I can only talk', 'the message changed on the way');
    must(!problems.length, problems.join('; '));
    await page.context().close();
    return 'heard without an answer';
  },

  async 'silently'(browser) {
    const { page, a, b, problems } = await two(browser);
    await a.check('input[value=silent]');
    const start = Date.now();
    await say(a, 'Psst');
    await headline(b, 'Received');
    const took = Date.now() - start;
    await headline(a, 'Delivered');
    must(!problems.length, problems.join('; '));
    await page.context().close();
    return `${took} ms from tap to text`;
  },

  async 'closing the microphone while playing, like iPhones need'(browser) {
    const { page, a, b, problems } = await two(browser);
    for (const f of [a, b]) {
      await f.click('#options');
      await f.click('#ears-row');
      await f.click('#options-sheet [data-close]');
    }
    const start = Date.now();
    await a.setInputFiles('#files', { name: 'x.bin', mimeType: '', buffer: randomBytes(12_000) });
    await a.click('#send');
    await headline(b, 'Received', 60_000);
    const took = Date.now() - start;
    await headline(a, 'Delivered');
    must(!problems.length, problems.join('; '));
    await page.context().close();
    return `12 KB in ${(took / 1000).toFixed(1)} s`;
  },

  async 'stopping, and going on later'(browser) {
    const { page, a, b, problems } = await two(browser);
    await a.setInputFiles('#files', { name: 'long.bin', mimeType: '', buffer: randomBytes(40_000) });
    await a.click('#send');
    const share = (f: Frame) => f.evaluate(() => Number(/(\d+)%/.exec(document.querySelector('.state')?.textContent ?? '')?.[1] ?? 0));
    await b.waitForFunction(() => Number(/(\d+)%/.exec(document.querySelector('.state')?.textContent ?? '')?.[1] ?? 0) >= 40, null, { timeout: 30_000 });
    await a.click('#send');
    await headline(b, 'Interrupted');
    await a.click('.item button[title="Send again"]');
    await headline(b, 'Receiving long.bin');
    const from = await share(b);
    must(from >= 35, `it went on from ${from}%`);
    await headline(b, 'Received', 60_000);
    await headline(a, 'Delivered');
    must((await b.$$('.item')).length === 1, 'it shows up twice');
    must(!problems.length, problems.join('; '));
    await page.context().close();
    return `went on from ${from}%`;
  },

  async 'a recording, through the real microphone input'() {
    const folder = mkdtempSync(join(tmpdir(), 'sedov-'));
    const [played, heard] = [join(folder, 'played.wav'), join(folder, 'heard.wav')];
    const tool = fileURLToPath(new URL(`../../target/release/sedov${process.platform === 'win32' ? '.exe' : ''}`, import.meta.url));
    execFileSync(tool, ['send', '-m', 'From the command line, across a room', '-o', played]);
    execFileSync(tool, ['room', played, heard, '--distance', '1.5']);
    const browser = await launch([
      '--use-fake-ui-for-media-stream',
      '--use-fake-device-for-media-stream',
      `--use-file-for-fake-audio-capture=${heard}`,
    ]);
    const page = await browser.newPage();
    await page.goto(HOME);
    await page.click('#mirror');
    await headline(page.mainFrame(), 'Received');
    must((await page.textContent('.said')) === 'From the command line, across a room', 'the message changed on the way');
    await browser.close();
    rmSync(folder, { recursive: true });
    return 'read at 1.5 m';
  },

  async 'things shared from other apps, and what is left after a restart'(browser) {
    const page = await (await browser.newContext()).newPage();
    await page.goto(HOME);
    await page.waitForFunction(() => document.getElementById('offline')!.textContent!.startsWith('Stored'), null, { timeout: 20_000 });
    await page.evaluate(() => {
      const form = document.createElement('form');
      Object.assign(form, { method: 'POST', action: './?share', enctype: 'multipart/form-data' });
      const [words, file] = [document.createElement('input'), document.createElement('input')];
      Object.assign(words, { name: 'text', value: 'Look at this' });
      const shared = new DataTransfer();
      shared.items.add(new File(['one two three'], 'Čaj & kafa.txt', { type: 'text/plain' }));
      Object.assign(file, { type: 'file', name: 'files' });
      file.files = shared.files;
      form.append(words, file);
      document.body.append(form);
      form.submit();
    });
    await page.waitForSelector('.piece.file b');
    must((await page.textContent('.piece.file b')) === 'Čaj & kafa.txt', 'the name changed');
    must((await page.inputValue('#text')) === 'Look at this', 'the text is missing');
    // Nobody is there to hear it, so it stays on the list until sent again.
    await page.goto(`${HOME}?quiet`);
    await page.evaluate(() => (navigator.mediaDevices.getUserMedia = () => Promise.reject(new Error('none'))));
    await page.fill('#text', 'Still here');
    await page.click('#send');
    await headline(page.mainFrame(), 'Played');
    await page.reload();
    await page.waitForSelector('.item .said');
    must((await page.textContent('.item .said')) === 'Still here', 'the list is empty after a restart');
    await page.evaluate(() => (navigator.mediaDevices.getUserMedia = () => Promise.reject(new Error('none'))));
    await page.click('.item button[title="Send again"]');
    await headline(page.mainFrame(), 'Played');
    await page.context().close();
    return 'both work';
  },

  async 'without internet, after one visit'(browser) {
    const context = await browser.newContext();
    const page = await context.newPage();
    await page.goto(HOME);
    await page.waitForFunction(() => document.getElementById('offline')!.textContent!.startsWith('Stored'), null, { timeout: 20_000 });
    await context.setOffline(true);
    server.kill();
    await page.goto(`${HOME}?air=x&on`);
    await headline(page.mainFrame(), 'Listening');
    await page.goto(`${HOME}demo.html`);
    await page.waitForSelector('iframe');
    await headline(page.frames().find((f) => f.url().includes('air='))!, 'Listening');
    await context.close();
    return 'opens and listens with the server gone';
  },
};

const server = spawn(process.execPath, ['node_modules/vite/bin/vite.js', 'preview', '--port', String(PORT), '--strictPort'], { stdio: 'pipe' });
await new Promise<void>((resolve, reject) => {
  server.stdout.on('data', (d: Buffer) => d.toString().includes('localhost') && resolve());
  server.on('exit', () => reject(new Error('The server did not start. Is the app built?')));
});
const engine = process.env.ENGINE;
function launch(args: string[] = []): Promise<Browser> {
  if (engine === 'firefox') return firefox.launch();
  if (engine === 'webkit') return webkit.launch();
  // Build machines have no graphics chip. Drawing would take all the time that
  // the sound needs, so there the app has to do without.
  if (process.env.CI) args = [...args, '--disable-gpu', '--disable-software-rasterizer'];
  return chromium.launch({ channel: 'chrome', args }).catch(() => chromium.launch({ channel: 'msedge', args }));
}
const browser = await launch();
let failed = 0;
const only = process.argv[2];
// Only Chrome and Edge can take a recording for the microphone.
const chosen = Object.entries(tests).filter(([name]) => (!only || name.includes(only)) && !(engine && name.startsWith('a recording')));
const run = async ([name, test]: [string, (b: Browser) => Promise<string>]) => {
  try {
    console.log(`ok      ${name}: ${await test(browser)}`);
  } catch (error) {
    failed++;
    console.log(`FAILED  ${name}: ${(error as Error).message.split('\n')[0]}`);
  }
};
// A few at a time: every phone has to keep up with real time. The one that
// takes the server away goes last.
const lanes = Number(process.env.JOBS ?? 3);
const last = chosen.filter(([name]) => name.startsWith('without'));
const rest = chosen.filter((t) => !last.includes(t));
await Promise.all(
  Array.from({ length: lanes }, async () => {
    for (let t = rest.shift(); t; t = rest.shift()) await run(t);
  }),
);
for (const t of last) await run(t);
await browser.close();
server.kill();
process.exit(failed ? 1 : 0);
