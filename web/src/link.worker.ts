/** Runs one phone's side of the conversation, away from the page. */
import { Core, type CoreEvent, type Setup, type View } from './core.ts';

export type ToLink =
  | { type: 'power'; module: WebAssembly.Module; inRate: number; outRate: number; ears: MessagePort }
  | { type: 'ears'; rate: number }
  | { type: 'configure'; setup: Setup }
  | { type: 'send'; key: string; parcel: Uint8Array<ArrayBuffer> }
  | { type: 'cancel' }
  | { type: 'played' }
  | { type: 'forget'; session: number };

export type FromLink =
  | { type: 'play'; sound: Float32Array<ArrayBuffer> }
  | { type: 'sent'; key: string; session: number }
  /** The microphone delivers sound now. */
  | { type: 'awake' }
  | { type: 'event'; event: CoreEvent }
  | { type: 'start'; session: number; bytes: Uint8Array<ArrayBuffer>; total: number }
  | { type: 'view'; view: View }
  | { type: 'map'; map: Uint8Array<ArrayBuffer> };

const post = (m: FromLink, transfer: Transferable[] = []) => postMessage(m, { transfer });
const now = () => performance.now() / 1000;

let core: Core | null = null;
let rate = 48000;
/** Seconds of sound processed since `since`, to notice falling behind. */
let [heard, since, effort] = [0, 0, 3];
let awake = false;
/** How much of each arriving parcel the page has seen. */
const shown = new Map<number, number>();

function pump(): void {
  if (!core) return;
  const sound = core.tick(now());
  if (sound) post({ type: 'play', sound }, [sound.buffer]);
  let symbols = 0;
  for (let e = core.nextEvent(); e; e = core.nextEvent()) {
    if (e.type === 'symbol') {
      symbols++;
      continue;
    }
    if (e.type === 'receiving') {
      // Pass on the beginning whenever there is a good deal more of it.
      const start = core.startOf(e.session);
      const before = shown.get(e.session) ?? 0;
      if (start.length > Math.max(60, before * 1.3)) {
        shown.set(e.session, start.length);
        post({ type: 'start', session: e.session, bytes: start, total: e.bytes }, [start.buffer]);
      }
    }
    if (e.type === 'received') shown.delete(e.session);
    if (e.type === 'sending') post({ type: 'map', map: core.sendingMap() });
    post({ type: 'event', event: e });
  }
  if (symbols > 0) post({ type: 'view', view: core.view() });
}

function hear(samples: Float32Array): void {
  if (!core) return;
  const t = now();
  if (!awake && samples.some((v) => v !== 0)) {
    awake = true;
    post({ type: 'awake' });
  }
  // A pause means the microphone was closed; start counting anew.
  if (since === 0 || t - since - heard > 2) [heard, since] = [0, t];
  heard += samples.length / rate;
  core.hear(samples, t);
  pump();
  // Slow phones fall behind when they try too hard on a bad signal.
  const late = now() - since - heard;
  const wanted = late > 0.5 ? 0 : late > 0.25 ? 1 : 3;
  if (wanted !== effort) core.setEffort((effort = wanted));
}

onmessage = ({ data }: MessageEvent<ToLink>) => {
  switch (data.type) {
    case 'power':
      core = new Core(data.module);
      core.powerOn(data.inRate, data.outRate);
      rate = data.inRate;
      data.ears.onmessage = (e: MessageEvent<Float32Array>) => hear(e.data);
      setInterval(pump, 20);
      break;
    case 'ears':
      rate = data.rate;
      since = 0;
      core?.newEars(data.rate);
      break;
    case 'configure':
      core?.configure(data.setup);
      break;
    case 'send':
      if (core) post({ type: 'sent', key: data.key, session: core.send(data.parcel, now()) });
      pump();
      break;
    case 'cancel':
      core?.cancel();
      break;
    case 'played':
      since = 0;
      core?.played(now());
      pump();
      break;
    case 'forget':
      core?.forget(data.session);
      break;
  }
};
