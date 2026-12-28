import './style.css';
import { renderSVG } from 'uqr';
import wasmUrl from '../../target/wasm32-unknown-unknown/release/sedov_wasm.wasm?url';
import { isApple, RealAir, VirtualAir, type Air } from './air.ts';
import { Core, type CoreEvent, type Parcel, type Progress, type Setup } from './core.ts';
import { Feed, label } from './feed.ts';
import { size, took, about } from './format.ts';
import { Instruments } from './instruments.ts';
import type { FromLink, ToLink } from './link.worker.ts';
import { Mirror } from './mirror.ts';
import { pixelsOf, read, thumb, toFile } from './photo.ts';
import { store as disk, type Item } from './store.ts';
import { openStudio } from './studio.ts';
import { Tray } from './tray.ts';

const $ = <T extends Element = HTMLElement>(id: string) => document.getElementById(id) as unknown as T;
const app = $('app');

// ---- settings ----

const query = new URLSearchParams(location.search);
/** Set in demos: this page is a virtual phone in a virtual room. */
const room = query.get('air');

const settings = {
  /** Close the microphone while playing. */
  ears: isApple,
  awake: true,
  /** Bytes per second that the last transfers reached. */
  speed: 8000,
  /** Seconds it took to reopen the microphone. */
  deafFor: 0,
};
if (!room) {
  try {
    Object.assign(settings, JSON.parse(localStorage.getItem('sedov') ?? '{}'));
  } catch {
    // Start with the usual ones.
  }
}
function keepSettings(): void {
  if (room) return;
  try {
    localStorage.setItem('sedov', JSON.stringify(settings));
  } catch {
    // Private windows may refuse. They apply until the page is closed.
  }
}

/** Virtual phones forget everything. */
const store: Pick<typeof disk, 'all' | 'put' | 'remove' | 'clear'> = room
  ? { all: async () => [], put: async () => undefined, remove: async () => undefined, clear: async () => undefined }
  : disk;

// ---- parts ----

const compiled = WebAssembly.compileStreaming(fetch(wasmUrl)).catch(async () =>
  WebAssembly.compile(await (await fetch(wasmUrl)).arrayBuffer()),
);
const module = await compiled;
const rough = new Core(module);
const studio = openStudio(module);
const air: Air = room ? new VirtualAir(room) : new RealAir(settings.ears);
if (air instanceof RealAir && settings.ears && settings.deafFor) air.deafFor = settings.deafFor;
const mirror = new Mirror($<HTMLCanvasElement>('glass'), $<HTMLCanvasElement>('bezel'));
const instruments = new Instruments($('instruments'));
const tray = new Tray($('tray'), studio, (sizes) => sizes.reduce((sum, n) => sum + rough.estimate(n, settings.speed, setup()), 0));
const text = $<HTMLTextAreaElement>('text');

let link: Worker | null = null;
let power: 'off' | 'starting' | 'on' | 'broken' = 'off';
/** Whether the microphone delivers anything yet. */
let hearing = false;
const post = (m: ToLink, transfer: Transferable[] = []) => link?.postMessage(m, transfer);
const seconds = () => performance.now() / 1000;

type Mode = 'one' | 'all' | 'silent';
const mode = (): Mode => (document.querySelector<HTMLInputElement>('input[name=mode]:checked')?.value ?? 'one') as Mode;

function setup(): Setup {
  // Without a microphone nobody's answer can be heard.
  const deaf = power === 'on' && !air.hears;
  return { silent: mode() === 'silent', broadcast: deaf || mode() === 'all', deafFor: air.deafFor };
}

// ---- items ----

const items = new Map<string, Item>();

/** One transfer under way. */
interface Transfer {
  item: Item;
  progress: Progress | null;
  since: number;
  /** Frames played without any answer. */
  unanswered: number;
  /** Bytes played that nobody has confirmed yet. */
  ahead: number;
  /** Progress as displayed: it never goes back for a few lost packets. */
  shown: number;
}

let sending: Transfer | null = null;
let receiving: Transfer | null = null;
const queue: Item[] = [];
let playing: { since: number; seconds: number } | null = null;
let noticed = 0;

interface Notice {
  headline: string;
  detail: string;
  mood?: 'sending' | 'receiving';
  until: number;
  choices?: [string, () => void][];
}
let notice: Notice | null = null;

function say(headline: string, detail = '', options: Partial<Notice> = {}): void {
  notice = { headline, detail, until: seconds() + 4.5, ...options };
  render();
}

function newItem(part: Partial<Item> & Pick<Item, 'incoming' | 'kind' | 'state'>): Item {
  const item: Item = { id: crypto.randomUUID(), at: Date.now(), session: -1, name: '', mime: '', size: 0, sealed: 0, ...part };
  items.set(item.id, item);
  return item;
}

function changed(item: Item): void {
  feed.update(item);
  app.dataset.items = feed.empty ? 'none' : 'some';
}

const feed = new Feed($('feed'), {
  open: (item) => view(item),
  copy: (item) => void copy(item.text ?? ''),
  keep: (item) => void keep(item),
  again,
  remove(item) {
    feed.remove(item.id);
    items.delete(item.id);
    void store.remove(item.id);
    if (item.incoming) post({ type: 'forget', session: item.session });
    app.dataset.items = feed.empty ? 'none' : 'some';
  },
});

async function copy(what: string): Promise<void> {
  try {
    await navigator.clipboard.writeText(what);
    say('Copied');
  } catch {
    say('Copying is not allowed here', 'Press and hold the text to select it.');
  }
}

const fileOf = (item: Item): File => {
  const name = item.kind === 'picture' ? `${item.name || 'Photo'}.jpg` : item.name || 'File';
  return new File([item.blob!], name, { type: item.kind === 'picture' ? 'image/jpeg' : item.mime });
};
const canShare = (file: File) => typeof navigator.canShare === 'function' && navigator.canShare({ files: [file] });

/** On iPhones only the share sheet can put something into Photos. */
async function keep(item: Item): Promise<void> {
  if (!item.blob) return;
  if (isApple && canShare(fileOf(item))) return share(item);
  save(item);
}

function save(item: Item): void {
  // Saved, never opened here: whatever is inside must not run as this page.
  const a = document.createElement('a');
  a.href = URL.createObjectURL(new Blob([item.blob!], { type: 'application/octet-stream' }));
  a.download = fileOf(item).name;
  a.click();
  setTimeout(() => URL.revokeObjectURL(a.href), 60_000);
}

async function share(item: Item): Promise<void> {
  try {
    await navigator.share({ files: [fileOf(item)] });
  } catch (error) {
    if ((error as Error).name !== 'AbortError') save(item);
  }
}

// ---- sending ----

function submit(): void {
  // Within the tap, or the browser will not let the sound out.
  void (power === 'on' ? air.wake() : start());
  const said = text.value.trim();
  text.value = '';
  fit();
  if (said) {
    const item = newItem({ incoming: false, kind: 'text', state: 'preparing', text: said, size: new TextEncoder().encode(said).length });
    const empty = new Uint8Array(0);
    void enqueue(item, studio.seal({ kind: 'text', name: '', mime: '', preview: empty, body: new TextEncoder().encode(said) }));
  }
  void tray.take().then((loads) => {
    for (const load of loads) {
      const { kind, name, mime, size, thumb } = load;
      void enqueue(newItem({ incoming: false, state: 'preparing', kind, name, mime, size, thumb }), load.parcel);
    }
  });
  text.blur();
}

async function enqueue(item: Item, parcel: Promise<Uint8Array<ArrayBuffer>>): Promise<void> {
  queue.push(item);
  changed(item);
  try {
    const sealed = await parcel;
    item.parcel = sealed;
    item.sealed = sealed.length;
    if (item.kind === 'picture') item.size = Math.min(item.size, sealed.length);
    item.state = 'queued';
  } catch {
    queue.splice(queue.indexOf(item), 1);
    item.state = 'stopped';
    say('This could not be prepared', `${label(item)} may be damaged, or too large for this phone.`);
  }
  changed(item);
  next();
}

function next(): void {
  if (sending || power !== 'on') return render();
  const item = queue[0];
  // Strictly in order, even if a later one is ready earlier.
  if (!item || item.state !== 'queued') return render();
  queue.shift();
  item.state = 'sending';
  item.at = Date.now();
  sending = { item, progress: null, since: seconds(), unanswered: 0, ahead: 0, shown: 0 };
  notice = null;
  post({ type: 'configure', setup: setup() });
  post({ type: 'send', key: item.id, parcel: item.parcel! });
  changed(item);
  render();
}

function sent(state: Item['state']): void {
  if (!sending) return;
  const { item, since, progress } = sending;
  item.state = state;
  item.at = Date.now();
  item.took = state === 'delivered' ? seconds() - since : undefined;
  sending = null;
  changed(item);
  void store.put(item);
  const facts = `${item.kind === 'text' ? 'Message' : `${label(item)}, ${size(item.size)}`}`;
  if (state === 'delivered') {
    // Short ones say little about the speed.
    if (progress && progress.blocks > 60) {
      settings.speed = Math.round(settings.speed * 0.5 + progress.speed * 0.5);
      keepSettings();
    }
    say('Delivered', `${facts}, in ${took(item.took!)}`, { mood: 'sending' });
  } else if (state === 'played') {
    say('Played', `Whoever was listening nearby has it now. ${facts}`, { mood: 'sending' });
  } else if (state === 'unanswered') {
    say('Nobody answered', 'Is Sedov open and listening on the other phone? Hold them close, with the volume all the way up.', {
      until: Infinity,
      choices: [
        ['Try again', () => again(item)],
        ['Play to everyone near', () => { choose('all'); again(item); }],
      ],
    });
  }
  next();
}

function again(item: Item): void {
  void (power === 'on' ? air.wake() : start());
  if (!item.parcel || queue.includes(item) || sending?.item === item) return;
  notice = null;
  // Up to the top of the list with it.
  feed.remove(item.id);
  item.took = undefined;
  item.state = 'preparing';
  void enqueue(item, Promise.resolve(item.parcel));
}

function stop(): void {
  post({ type: 'cancel' });
  air.hush();
  for (const item of queue.splice(0)) {
    item.state = 'stopped';
    changed(item);
  }
  sent(sending && setup().broadcast ? 'played' : 'stopped');
}

function choose(m: Mode): void {
  document.querySelector<HTMLInputElement>(`input[name=mode][value=${m}]`)!.checked = true;
  configure();
}

function configure(): void {
  post({ type: 'configure', setup: setup() });
  tray.refresh();
  render();
}

// ---- receiving ----

/** What has been seen of things still arriving. */
const known = new Map<number, { item: Item; since: number; settled: boolean }>();

function arriving(p: Progress): void {
  let k = known.get(p.session);
  if (!k) {
    // Perhaps the rest of something that was interrupted.
    const before = [...items.values()].find((i) => i.state === 'stalled' && i.session === p.session);
    const item = before ?? newItem({ incoming: true, kind: 'file', state: 'receiving', session: p.session });
    // It began when its first tones were heard.
    k = { item, since: seconds() - noticed < 3 ? noticed : seconds(), settled: false };
    known.set(p.session, k);
  }
  const { item } = k;
  item.state = 'receiving';
  if (!item.size) item.size = p.bytes;
  item.sealed = p.bytes;
  if (receiving?.item !== item) {
    receiving = { item, progress: p, since: k.since, unanswered: 0, ahead: 0, shown: 0 };
    mirror.show(null);
    notice = null;
  }
  receiving.progress = p;
  if (item.name || item.text || p.blocks > 14) changed(item);
}

const developed = (picture: Uint8Array) => studio.show(picture).then((p) => p && pixelsOf(p), () => null);

/** Show as much as can be told from the beginning. */
async function glimpse(session: number, bytes: Uint8Array<ArrayBuffer>, total: number): Promise<void> {
  const k = known.get(session);
  if (!k || k.settled) return;
  const opened = await studio.open(bytes, total).catch(() => null);
  if (!opened || k.item.state !== 'receiving') return;
  const { parcel } = opened;
  describe(k.item, parcel, opened.size);
  // Nothing more to see until all of it is here.
  k.settled = parcel.kind === 'file';
  const picture = parcel.kind === 'picture' ? parcel.body : parcel.preview;
  if (picture.length > 12) {
    const pixels = await developed(picture);
    if (pixels && k.item.state === 'receiving') {
      mirror.show(pixels);
      k.item.thumb = await thumb(pixels);
    }
  }
  if (k.item.state === 'receiving') changed(k.item);
}

function describe(item: Item, parcel: Parcel, size: number): void {
  item.kind = parcel.kind;
  item.name = parcel.name;
  item.mime = parcel.mime;
  item.size = size;
  if (parcel.kind === 'text') item.text = new TextDecoder().decode(parcel.body).replace(/\uFFFD+$/, '');
}

async function arrived(session: number, content: Uint8Array<ArrayBuffer>): Promise<void> {
  const k = known.get(session);
  known.delete(session);
  const item = k?.item ?? newItem({ incoming: true, kind: 'file', state: 'receiving', session });
  const time = seconds() - (k?.since ?? seconds());
  item.sealed = content.length;
  const opened = await studio.open(content, content.length).catch(() => null);
  if (!opened) {
    // Its checksums are right, so it comes from a newer version of Sedov.
    receiving = null;
    feed.remove(item.id);
    items.delete(item.id);
    say('This cannot be opened', 'It may come from a newer version of Sedov. Reload this page while online.');
    return;
  }
  describe(item, opened.parcel, opened.size);
  let pixels: ImageData | null = null;
  if (item.kind === 'picture') {
    pixels = await developed(opened.parcel.body);
    if (pixels) item.blob = await toFile(pixels);
  } else if (item.kind === 'file') {
    item.blob = new Blob([opened.parcel.body], { type: item.mime });
    if (item.mime.startsWith('image/')) {
      pixels = await read(item.blob).catch(() => null);
    }
  }
  if (pixels) {
    mirror.show(pixels);
    item.thumb = await thumb(pixels);
  }
  item.state = 'received';
  item.at = Date.now();
  item.took = time;
  // The same thing again, from before this page was opened?
  const twin = [...items.values()].find((i) => i !== item && i.incoming && i.session === session && i.state === 'received');
  if (twin) {
    feed.remove(item.id);
    items.delete(item.id);
    feed.flash(twin.id);
  } else {
    changed(item);
    void store.put(item);
  }
  if (receiving?.item === item) receiving = null;
  navigator.vibrate?.([25, 40, 60]);
  const what = item.kind === 'text' ? 'Message' : `${label(item)}, ${size(item.size)}`;
  say('Received', `${what}, in ${took(time)}`, { mood: 'receiving', until: seconds() + 6 });
}

// ---- the link ----

function on(e: CoreEvent): void {
  switch (e.type) {
    case 'noticed':
      noticed = seconds();
      break;
    case 'receiving':
      arriving(e);
      break;
    case 'received':
      void arrived(e.session, e.content);
      break;
    case 'repeated': {
      const twin = [...items.values()].find((i) => i.incoming && i.session === e.session);
      if (twin) feed.flash(twin.id);
      say('Already here', twin ? `${label(twin)} arrived before.` : 'This arrived before.');
      break;
    }
    case 'stalled': {
      const k = known.get(e.session);
      known.delete(e.session);
      if (!k) break;
      k.item.state = 'stalled';
      if (receiving?.item === k.item) receiving = null;
      changed(k.item);
      say('Interrupted', 'When it is sent again, it goes on where it stopped.', { until: seconds() + 8 });
      break;
    }
    case 'sending':
      if (sending) {
        if (sending.progress && (e.have > sending.progress.have || e.quality !== sending.progress.quality)) sending.unanswered = 0;
        // Nobody confirmed the last frame, so do not pretend it arrived.
        else if (sending.unanswered > 0) sending.shown = 0;
        sending.progress = e;
        sending.ahead = 0;
      }
      break;
    case 'delivered':
      if (sending?.item.session === e.session) sent('delivered');
      break;
    case 'unanswered':
      if (sending?.item.session === e.session) sent('unanswered');
      break;
  }
  render();
}

async function play(sound: Float32Array<ArrayBuffer>): Promise<void> {
  playing = { since: seconds(), seconds: sound.length / air.outRate };
  await air.play(sound);
  if (sending) {
    sending.unanswered++;
    sending.ahead += (seconds() - playing.since) * (sending.progress?.speed ?? 0);
    const p = sending.progress;
    // Nobody confirms a broadcast. After half as much again it should do.
    if (p && setup().broadcast && p.have >= p.blocks * 1.35 + 2) stop();
  }
  playing = null;
  post({ type: 'played' });
  render();
}

function onLink({ data }: MessageEvent<FromLink>): void {
  switch (data.type) {
    case 'play':
      void play(data.sound);
      break;
    case 'sent': {
      const item = items.get(data.key);
      if (item) item.session = data.session;
      break;
    }
    case 'awake':
      hearing = true;
      if (notice?.headline === MUTE[0]) notice = null;
      render();
      break;
    case 'event':
      on(data.event);
      break;
    case 'start':
      void glimpse(data.session, data.bytes, data.total);
      break;
    case 'view':
      if (!sending || receiving) mirror.bands = data.view.map;
      // Where there is room for the instruments, they come out by themselves.
      if (!instruments.seen && matchMedia('(min-width: 900px) and (min-height: 700px)').matches) panel(true);
      instruments.show(data.view);
      break;
    case 'map':
      if (!receiving) mirror.bands = data.map;
      break;
  }
}

const MUTE = ['The microphone is silent', 'This phone may have switched it off for all apps. Look in its quick settings.'] as const;

async function start(): Promise<void> {
  if (power === 'starting' || power === 'on') return;
  if (!room && !isSecureContext) {
    power = 'broken';
    say('This address is not secure', 'Browsers only let pages listen if their address starts with https.', { until: Infinity });
    return;
  }
  power = 'starting';
  notice = null;
  render();
  try {
    const ears = await air.powerOn();
    link = new Worker(new URL('./link.worker.ts', import.meta.url), { type: 'module', name: 'link' });
    link.onmessage = onLink;
    post({ type: 'power', module, inRate: air.inRate, outRate: air.outRate, ears }, [ears]);
    air.onears = (rate) => {
      post({ type: 'ears', rate });
      settings.deafFor = air.deafFor;
      keepSettings();
      configure();
    };
    mirror.air = air;
    power = 'on';
    configure();
    void keepAwake();
    hearing ||= !air.hears;
    setTimeout(() => {
      if (hearing) return;
      hearing = true;
      say(...MUTE, { until: Infinity });
    }, 3000);
    if (!air.hears) {
      say('This phone cannot hear', 'It can still play to everyone near. To receive, allow the microphone in the browser’s settings and reload.', { until: seconds() + 12 });
    }
    next();
  } catch (error) {
    power = 'off';
    say('The sound did not start', (error as Error).message, { until: Infinity, choices: [['Try again', () => void start()]] });
  }
}

// ---- what it all looks like ----

function render(): void {
  const now = seconds();
  if (notice && now > notice.until) {
    notice = null;
    mirror.show(null);
  }
  const active = receiving ?? sending;
  let [headline, detail] = ['Send anything by sound', 'Photos, files and messages, from phone to phone. No internet, no pairing, no account.'];
  const ready = power === 'on' && hearing;
  let mood: 'off' | 'listening' | 'sending' | 'receiving' = ready ? 'listening' : 'off';
  let progress: number | null = null;
  let choices: Notice['choices'] = [];

  if (active) {
    const incoming = active === receiving;
    mood = incoming ? 'receiving' : 'sending';
    const p = active.progress;
    const name = { text: 'a message', picture: 'a photo', file: active.item.name || 'something' }[active.item.kind];
    headline = `${incoming ? 'Receiving' : 'Sending'} ${name}`;
    detail = '';
    if (p) {
      let have = p.have / p.blocks;
      if (!incoming) {
        // The answer is still to come; until then go by what was played.
        const played = active.ahead + (playing ? (now - playing.since) * p.speed : 0);
        have = setup().broadcast && playing ? (have * (now - playing.since)) / playing.seconds : have + played / p.bytes;
        have = Math.min(0.985, have);
      }
      active.shown = progress = Math.min(1, Math.max(have, active.shown));
      feed.progress(active.item, progress);
      const left = rough.estimate(Math.max(1, p.bytes * (1 - progress)), p.speed || settings.speed, setup());
      detail = `${size(Math.round(p.bytes * progress))} of ${size(p.bytes)}`;
      if (p.blocks > 14) detail += `, ${about(left)} left`;
    }
    if (!incoming && active.unanswered >= 2 && !setup().broadcast) {
      headline = 'No answer yet';
      detail = 'Turn the volume all the way up and hold the bottom edges of the phones close together.';
    }
  } else if (notice) {
    ({ headline, detail } = notice);
    choices = notice.choices ?? [];
    mood = notice.mood ?? mood;
    if (notice.mood) progress = 1;
  } else if (power === 'starting') {
    [headline, detail] = ['Allow the microphone', 'It is how this phone hears the other one. Nothing is recorded.'];
  } else if (power === 'on' && !ready) {
    [headline, detail] = ['One moment', 'The microphone is starting.'];
  } else if (ready) {
    headline = air.hears ? 'Listening' : 'Ready to send';
    detail = {
      one: feed.empty ? 'Open Sedov on the other phone too. Turn both up loud and hold the bottom edges close together.' : '',
      all: 'Everyone near with Sedov open gets it. Nobody confirms, so it takes longer.',
      silent: 'Uses tones that most people cannot hear. Slower, and the phones must be close.',
    }[mode()];
    if (!air.hears) detail = 'Without the microphone, this phone can only play to everyone near.';
  }

  app.dataset.power = power === 'on' && !ready ? 'starting' : power;
  app.dataset.mood = mood;
  mirror.mood = mood;
  mirror.progress = progress;
  put($('call'), power === 'on' ? 'Show the instruments' : 'Tap to start');
  if (!active && !notice?.mood) mirror.bands = null;
  put($('headline'), headline);
  put($('detail'), detail);
  const box = $('choices');
  if (box.dataset.for !== choices.map((c) => c[0]).join()) {
    box.dataset.for = choices.map((c) => c[0]).join();
    box.replaceChildren(
      ...choices.map(([says, act], i) => {
        const b = document.createElement('button');
        b.type = 'button';
        b.className = i === 0 ? 'solid' : 'quiet';
        b.textContent = says;
        b.onclick = act;
        return b;
      }),
    );
  }

  app.toggleAttribute('data-tray', !tray.empty);
  const draft = text.value.trim() !== '' || !tray.empty;
  const stops = !draft && sending !== null;
  const button = $<HTMLButtonElement>('send');
  button.disabled = !draft && !stops;
  app.toggleAttribute('data-busy', stops);
  if (button.dataset.stops !== String(stops)) {
    button.dataset.stops = String(stops);
    button.setAttribute('aria-label', stops ? 'Stop sending' : 'Send');
    button.querySelector('use')!.setAttribute('href', stops ? '#i-stop' : '#i-up');
  }
}

function put(node: HTMLElement, words: string): void {
  if (node.textContent !== words) node.textContent = words;
}

setInterval(() => {
  if (receiving || sending || notice) render();
}, 100);

function fit(): void {
  if (CSS.supports('field-sizing', 'content')) return;
  text.style.height = 'auto';
  text.style.height = `${text.scrollHeight}px`;
}

// ---- controls ----

$('mirror').onclick = () => {
  if (power === 'on') panel(Boolean($('instruments').hidden));
  else void start();
};
function panel(open: boolean): void {
  $('instruments').hidden = !open;
  app.toggleAttribute('data-panel', open);
  $('mirror').setAttribute('aria-expanded', String(open));
  instruments.draw();
}
$<HTMLFormElement>('composer').onsubmit = (e) => {
  e.preventDefault();
  if (text.value.trim() || !tray.empty) submit();
  else if (sending) stop();
};
text.oninput = () => {
  fit();
  render();
};
text.onkeydown = (e) => {
  // Phones have a send button right there, and no other way to a new line.
  if (e.key === 'Enter' && !e.shiftKey && !e.isComposing && matchMedia('(pointer: fine)').matches) {
    e.preventDefault();
    $<HTMLFormElement>('composer').requestSubmit();
  }
};
for (const radio of document.querySelectorAll<HTMLInputElement>('input[name=mode]')) radio.onchange = configure;

const files = $<HTMLInputElement>('files');
$('attach').onclick = () => files.click();
files.onchange = () => {
  void tray.add([...(files.files ?? [])]);
  files.value = '';
};
tray.onchange = render;
tray.onrefuse = (why) => say('Too much for sound', why, { until: seconds() + 7 });
addEventListener('paste', (e) => {
  const pasted = [...(e.clipboardData?.files ?? [])];
  if (!pasted.length) return;
  e.preventDefault();
  void tray.add(pasted);
});
addEventListener('dragover', (e) => {
  if (!e.dataTransfer?.types.includes('Files')) return;
  e.preventDefault();
  document.body.classList.add('dropping');
});
addEventListener('dragleave', (e) => {
  if (!e.relatedTarget) document.body.classList.remove('dropping');
});
addEventListener('drop', (e) => {
  document.body.classList.remove('dropping');
  if (!e.dataTransfer?.files.length) return;
  e.preventDefault();
  void tray.add([...e.dataTransfer.files]);
});

// ---- sheets ----

for (const dialog of document.querySelectorAll('dialog')) {
  dialog.addEventListener('click', (e) => {
    if (e.target === dialog || (e.target as Element).closest('[data-close]')) dialog.close();
  });
}

const home = location.origin + location.pathname;
$('invite').onclick = () => {
  if (!$('qr').firstChild) $('qr').innerHTML = renderSVG(home, { border: 0 });
  $('link').textContent = home.replace(/^https?:\/\//, '');
  $<HTMLDialogElement>('invite-sheet').showModal();
};
$('share-link').onclick = async () => {
  if (navigator.share) await navigator.share({ title: 'Sedov', url: home }).catch(() => undefined);
  else {
    await navigator.clipboard.writeText(home).catch(() => undefined);
    $('share-link').textContent = 'Link copied';
  }
};

$('options').onclick = () => $<HTMLDialogElement>('options-sheet').showModal();
const ears = $<HTMLInputElement>('ears');
ears.checked = settings.ears;
ears.onchange = () => {
  settings.ears = ears.checked;
  settings.deafFor = 0;
  if (air instanceof RealAir) air.closeEars(ears.checked);
  keepSettings();
  configure();
};
const awake = $<HTMLInputElement>('awake');
awake.checked = settings.awake;
awake.onchange = () => {
  settings.awake = awake.checked;
  keepSettings();
  void keepAwake();
};
$('clear').onclick = () => {
  if (!confirm('Delete everything sent and received from this phone?')) return;
  for (const item of [...items.values()]) {
    if (['received', 'stalled'].includes(item.state) || (!item.incoming && item !== sending?.item && !queue.includes(item))) {
      feed.remove(item.id);
      items.delete(item.id);
      if (item.incoming) post({ type: 'forget', session: item.session });
    }
  }
  void store.clear();
  app.dataset.items = feed.empty ? 'none' : 'some';
  $<HTMLDialogElement>('options-sheet').close();
};

let shownItem: Item | null = null;
let shownUrl = '';
function view(item: Item): void {
  if (!item.blob) return;
  if (!item.thumb) return void keep(item);
  shownItem = item;
  URL.revokeObjectURL(shownUrl);
  shownUrl = URL.createObjectURL(item.blob);
  $<HTMLImageElement>('viewed').src = shownUrl;
  $<HTMLImageElement>('viewed').alt = label(item);
  $('view-share').hidden = !canShare(fileOf(item));
  $<HTMLDialogElement>('viewer').showModal();
}
$('view-save').onclick = () => shownItem && save(shownItem);
$('view-share').onclick = () => shownItem && void share(shownItem);

// ---- being an app ----

let lock: WakeLockSentinel | null = null;
async function keepAwake(): Promise<void> {
  if (power !== 'on' || !settings.awake) {
    await lock?.release();
    lock = null;
    return;
  }
  if (lock || document.hidden || !navigator.wakeLock) return;
  lock = await navigator.wakeLock.request('screen').catch(() => null);
  lock?.addEventListener('release', () => (lock = null));
}
document.addEventListener('visibilitychange', () => {
  if (document.hidden || power !== 'on') return;
  void air.wake();
  void keepAwake();
});

let install: (Event & { prompt(): Promise<void> }) | null = null;
addEventListener('beforeinstallprompt', (e) => {
  e.preventDefault();
  install = e as typeof install;
  $('install').hidden = false;
});
$('install').onclick = async () => {
  await install?.prompt();
  $('install').hidden = true;
};
const installed = matchMedia('(display-mode: standalone)').matches || (navigator as { standalone?: boolean }).standalone;
$('install-hint').hidden = !isApple || Boolean(installed);

const offline = $('offline');
offline.textContent = 'This page is not stored on this phone yet.';
if (import.meta.env.PROD && 'serviceWorker' in navigator && !room) {
  navigator.serviceWorker
    .register('./sw.js')
    .then(() => navigator.serviceWorker.ready)
    .then(() => (offline.textContent = 'Stored on this phone. It opens without internet.'))
    .catch(() => undefined);
}

/** Things shared to Sedov from another app; the service worker kept them. */
async function takeShared(): Promise<void> {
  const cache = await caches.open('sedov-shared');
  for (const request of await cache.keys()) {
    const response = (await cache.match(request))!;
    if (request.url.endsWith('/text')) {
      text.value = await response.text();
      fit();
    } else {
      const name = decodeURIComponent(response.headers.get('x-name') ?? 'File');
      await tray.add([new File([await response.blob()], name, { type: response.headers.get('content-type') ?? '' })]);
    }
    await cache.delete(request);
  }
  history.replaceState(null, '', './');
  render();
}

for (const item of (await store.all()).reverse()) {
  if (item.state === 'receiving') item.state = 'stalled';
  items.set(item.id, item);
  feed.update(item);
}
app.dataset.items = feed.empty ? 'none' : 'some';
if (query.has('shared')) void takeShared();
render();
if (room && query.has('on')) void start();
