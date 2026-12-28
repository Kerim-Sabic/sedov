/** Typed access to the Rust core. Runs in workers, and in Node for tests. */

export type Kind = 'text' | 'file' | 'picture';
const KINDS: Kind[] = ['text', 'file', 'picture'];

export interface Progress {
  session: number;
  have: number;
  blocks: number;
  bytes: number;
  speed: number;
  quality: number;
}

export type CoreEvent =
  | { type: 'noticed' | 'symbol' }
  | ({ type: 'receiving' | 'sending' } & Progress)
  | { type: 'received'; session: number; content: Uint8Array<ArrayBuffer> }
  | { type: 'repeated' | 'stalled' | 'delivered' | 'unanswered'; session: number };

export interface Parcel {
  kind: Kind;
  name: string;
  mime: string;
  preview: Uint8Array<ArrayBuffer>;
  body: Uint8Array<ArrayBuffer>;
}

export interface Setup {
  silent: boolean;
  broadcast: boolean;
  /** Seconds this device cannot listen after playing a sound. */
  deafFor: number;
}

export interface Picture {
  width: number;
  height: number;
  rgba: Uint8ClampedArray<ArrayBuffer>;
}

export const BANDS = 34;
export const ECHO = 160;

/** What the receiver currently sees. */
export interface View {
  /** Signal quality of each sub-band in dB. */
  snr: Float32Array;
  /** Bits per carrier in each sub-band. */
  map: Float32Array;
  /** The room's echo in dB, 0.33 ms per value. */
  echo: Float32Array;
  /** Demodulated points, as pairs. */
  points: Float32Array;
}

interface Exports {
  memory: WebAssembly.Memory;
  reserve(len: number): number;
  output(): number;
  sound(): number;
  numbers(): number;
  power_on(seed: number, inRate: number, outRate: number): void;
  new_ears(inRate: number): void;
  configure(silent: number, broadcast: number, deafFor: number): void;
  set_effort(replays: number): void;
  hear(count: number, now: number): void;
  tick(now: number): number;
  played(now: number): void;
  send(len: number, now: number): number;
  cancel(): void;
  forget(session: number): void;
  hearing(): number;
  next_event(): number;
  start_of(session: number): number;
  view(): number;
  sending_map(): number;
  estimate(bytes: number, speed: number, silent: number, broadcast: number, deafFor: number): number;
  seal(kind: number, name: number, mime: number, preview: number, body: number): number;
  open(len: number, total: number): number;
  encode_picture(width: number, height: number, budget: number): number;
  decode_picture(len: number): number;
}

const text = new TextEncoder();
const untext = new TextDecoder();

export class Core {
  private readonly x: Exports;

  constructor(module: WebAssembly.Module) {
    this.x = new WebAssembly.Instance(module, {}).exports as unknown as Exports;
  }

  private put(...parts: Uint8Array[]): number {
    const length = parts.reduce((n, p) => n + p.length, 0);
    const at = this.x.reserve(length);
    const memory = new Uint8Array(this.x.memory.buffer);
    let end = at;
    for (const p of parts) {
      memory.set(p, end);
      end += p.length;
    }
    return length;
  }

  private take(length: number): Uint8Array<ArrayBuffer> {
    return new Uint8Array(this.x.memory.buffer, this.x.output(), length).slice() as Uint8Array<ArrayBuffer>;
  }

  private numbers(): Float64Array {
    return new Float64Array(this.x.memory.buffer, this.x.numbers(), 8);
  }

  // ---- the phone ----

  powerOn(inRate: number, outRate: number): void {
    this.x.power_on(Math.random(), inRate, outRate);
  }

  newEars(inRate: number): void {
    this.x.new_ears(inRate);
  }

  configure(s: Setup): void {
    this.x.configure(+s.silent, +s.broadcast, s.deafFor);
  }

  setEffort(replays: number): void {
    this.x.set_effort(replays);
  }

  hear(samples: Float32Array, now: number): void {
    const at = this.x.reserve(samples.byteLength);
    new Uint8Array(this.x.memory.buffer, at, samples.byteLength).set(
      new Uint8Array(samples.buffer, samples.byteOffset, samples.byteLength),
    );
    this.x.hear(samples.length, now);
  }

  /** Sound to play now, if any. Call `played` when it is over. */
  tick(now: number): Float32Array<ArrayBuffer> | null {
    const count = this.x.tick(now);
    if (count === 0) return null;
    return new Float32Array(this.x.memory.buffer, this.x.sound(), count).slice() as Float32Array<ArrayBuffer>;
  }

  played(now: number): void {
    this.x.played(now);
  }

  send(parcel: Uint8Array, now: number): number {
    return this.x.send(this.put(parcel), now);
  }

  cancel(): void {
    this.x.cancel();
  }

  forget(session: number): void {
    this.x.forget(session);
  }

  hearing(): boolean {
    return this.x.hearing() === 1;
  }

  nextEvent(): CoreEvent | null {
    const type = this.x.next_event();
    if (type === 0) return null;
    if (type === 1) return { type: 'noticed' };
    if (type === 2) return { type: 'symbol' };
    const [session, have, blocks, bytes, speed, quality] = this.numbers() as unknown as number[];
    switch (type) {
      case 3:
        return { type: 'receiving', session, have, blocks, bytes, speed, quality };
      case 4:
        return { type: 'received', session, content: this.take(bytes) };
      case 7:
        return { type: 'sending', session, have, blocks, bytes, speed, quality };
      default:
        return { type: ({ 5: 'repeated', 6: 'stalled', 8: 'delivered', 9: 'unanswered' } as const)[type as 5], session };
    }
  }

  /** Something still arriving, from its beginning up to the first gap. */
  startOf(session: number): Uint8Array<ArrayBuffer> {
    return this.take(this.x.start_of(session));
  }

  view(): View {
    const count = this.x.view();
    const f = new Float32Array(this.x.memory.buffer.slice(this.x.output(), this.x.output() + 4 * count));
    return {
      snr: f.subarray(0, BANDS),
      map: f.subarray(BANDS, 2 * BANDS),
      echo: f.subarray(2 * BANDS, 2 * BANDS + ECHO),
      points: f.subarray(2 * BANDS + ECHO),
    };
  }

  /** Bits per carrier in each sub-band of what is being sent. */
  sendingMap(): Uint8Array<ArrayBuffer> {
    return this.take(this.x.sending_map());
  }

  /** Seconds it takes to deliver `bytes` at `speed` bytes per second. */
  estimate(bytes: number, speed: number, s: Setup): number {
    return this.x.estimate(bytes, speed, +s.silent, +s.broadcast, s.deafFor);
  }

  // ---- parcels and pictures ----

  seal(p: Parcel): Uint8Array<ArrayBuffer> {
    const [name, mime] = [text.encode(p.name), text.encode(p.mime)];
    this.put(name, mime, p.preview, p.body);
    return this.take(this.x.seal(KINDS.indexOf(p.kind), name.length, mime.length, p.preview.length, p.body.length));
  }

  /** `size` is the whole body's length; `parcel.body` may be just its start. */
  open(data: Uint8Array, total = data.length): { parcel: Parcel; size: number } | null {
    if (this.x.open(this.put(data), total) === 0) return null;
    const [kind, name, mime, preview, body, size] = this.numbers() as unknown as number[];
    const all = this.take(name + mime + preview + body);
    let at = 0;
    const next = (n: number) => all.slice(at, (at += n));
    return {
      parcel: {
        kind: KINDS[kind],
        name: untext.decode(next(name)),
        mime: untext.decode(next(mime)),
        preview: next(preview),
        body: next(body),
      },
      size,
    };
  }

  encodePicture(rgba: Uint8Array | Uint8ClampedArray, width: number, height: number, budget: number): Uint8Array<ArrayBuffer> {
    this.put(rgba instanceof Uint8Array ? rgba : new Uint8Array(rgba.buffer, rgba.byteOffset, rgba.length));
    return this.take(this.x.encode_picture(width, height, budget));
  }

  /** Any beginning of a picture will do. */
  decodePicture(data: Uint8Array): Picture | null {
    const n = this.x.decode_picture(this.put(data));
    if (n === 0) return null;
    const [width, height] = this.numbers() as unknown as number[];
    return { width, height, rgba: new Uint8ClampedArray(this.take(n).buffer) };
  }
}
