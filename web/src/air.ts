/** The way out of this phone and back in: speaker and microphone. */

/** Points on the frequency scale of `spectrum`, 0 to 20 kHz. */
export const BINS = 256;
export const TOP_HZ = 20000;
/** Place of a frequency on that scale, 0 to 1. Low ones get more room. */
export const place = (hz: number) => (hz / TOP_HZ) ** 0.6;
const hzAt = (i: number) => TOP_HZ * ((i + 0.5) / BINS) ** (1 / 0.6);

export interface Air {
  readonly inRate: number;
  readonly outRate: number;
  /** Whether there is a microphone. */
  readonly hears: boolean;
  readonly playing: boolean;
  /** Seconds this phone cannot listen after playing something. */
  readonly deafFor: number;
  /** Called with its sample rate whenever the microphone was opened anew. */
  onears: ((rate: number) => void) | null;
  /** Must be called from a tap. The port delivers what the microphone hears. */
  powerOn(): Promise<MessagePort>;
  play(sound: Float32Array<ArrayBuffer>): Promise<void>;
  hush(): void;
  /** Loudness of `BINS` frequencies, 0 to 1, of what is played or heard now. */
  spectrum(out: Float32Array): void;
  /** After the app was in the background. */
  wake(): Promise<void>;
}

const nav = navigator as Navigator & { audioSession?: { type: string } };

export const isApple =
  /iPad|iPhone|iPod/.test(navigator.userAgent) || (navigator.platform === 'MacIntel' && navigator.maxTouchPoints > 1);

const MICROPHONE: MediaStreamConstraints = {
  audio: { echoCancellation: false, noiseSuppression: false, autoGainControl: false, channelCount: 1 },
};

const wait = (ms: number) => new Promise<void>((done) => setTimeout(done, ms));

/** Turns decibels into 0 to 1, relative to how quiet it usually is. */
class Scale {
  private floor = -100;

  apply(db: Float32Array | number[], out: Float32Array): void {
    let sum = 0;
    for (let i = 0; i < BINS; i++) sum += Math.max(-130, db[i]);
    const mean = sum / BINS;
    // Down quickly, up slowly: speech must not count as silence.
    this.floor += (mean - this.floor) * (mean < this.floor ? 0.2 : 0.004);
    for (let i = 0; i < BINS; i++) out[i] = Math.min(1, Math.max(0, (db[i] - this.floor - 5) / 42));
  }
}

export class RealAir implements Air {
  onears: ((rate: number) => void) | null = null;
  playing = false;
  deafFor = 0;
  private ctx!: AudioContext;
  private ears!: AudioWorkletNode;
  private stream: MediaStream | null = null;
  private source: MediaStreamAudioSourceNode | null = null;
  private inside!: AnalyserNode;
  private outside!: AnalyserNode;
  private voice: AudioBufferSourceNode | null = null;
  private readonly db = new Float32Array(1024);
  private readonly warped = new Float32Array(BINS);
  private readonly scales = [new Scale(), new Scale()];

  /** iPhones play quietly while the microphone is open, so it is closed meanwhile. */
  private closesEars!: boolean;

  constructor(closesEars: boolean) {
    this.closeEars(closesEars);
  }

  closeEars(yes: boolean): void {
    this.closesEars = yes;
    this.deafFor = yes ? 0.6 : 0;
  }

  get inRate(): number {
    return this.ctx.sampleRate;
  }
  get outRate(): number {
    return this.ctx.sampleRate;
  }
  get hears(): boolean {
    return this.stream !== null;
  }

  async powerOn(): Promise<MessagePort> {
    if (nav.audioSession) nav.audioSession.type = 'play-and-record';
    // The microphone first: Safari then lets the page make sounds, and at the
    // rate that the microphone runs at.
    const stream = await this.open();
    this.ctx = new AudioContext({ latencyHint: 'interactive' });
    void this.ctx.resume();
    const analyser = () => new AnalyserNode(this.ctx, { fftSize: 2048, smoothingTimeConstant: 0 });
    this.inside = analyser();
    this.outside = analyser();
    this.outside.connect(this.ctx.destination);
    // Loudspeakers go to sleep in silence and swallow the start of what comes
    // next. A hiss too faint for anyone to hear keeps them awake.
    const hiss = this.ctx.createBuffer(1, this.ctx.sampleRate, this.ctx.sampleRate);
    hiss.copyToChannel(Float32Array.from({ length: hiss.length }, () => (Math.random() - 0.5) * 2e-4), 0);
    const awake = new AudioBufferSourceNode(this.ctx, { buffer: hiss, loop: true });
    awake.connect(this.ctx.destination);
    awake.start();
    await this.ctx.audioWorklet.addModule('./ears.js');
    this.ears = new AudioWorkletNode(this.ctx, 'ears', {
      channelCount: 1,
      channelCountMode: 'explicit',
      channelInterpretation: 'discrete',
    });
    // Nodes that lead nowhere may be skipped. This one leads to silence.
    this.ears.connect(new GainNode(this.ctx, { gain: 0 })).connect(this.ctx.destination);
    const wire = new MessageChannel();
    this.ears.port.postMessage(wire.port1, [wire.port1]);
    this.attach(stream);
    return wire.port2;
  }

  private open(): Promise<MediaStream | null> {
    if (!navigator.mediaDevices?.getUserMedia) return Promise.resolve(null);
    return navigator.mediaDevices.getUserMedia(MICROPHONE).catch(() => null);
  }

  private attach(stream: MediaStream | null): void {
    this.stream = stream;
    if (!stream) return;
    this.source = this.ctx.createMediaStreamSource(stream);
    this.source.connect(this.ears);
    this.source.connect(this.inside);
    this.onears?.(this.inRate);
  }

  private detach(): void {
    this.source?.disconnect();
    this.stream?.getTracks().forEach((t) => t.stop());
    this.source = null;
  }

  async play(sound: Float32Array<ArrayBuffer>): Promise<void> {
    const reopen = this.closesEars && this.stream !== null;
    this.playing = true;
    if (reopen) {
      this.detach();
      if (nav.audioSession) nav.audioSession.type = 'playback';
      // The loudspeaker needs a moment to take over, or the first tones are lost.
      await wait(120);
    }
    await this.running();
    // What is played in the first moments may never reach the loudspeaker.
    const young = 0.25 - this.ctx.currentTime;
    if (young > 0) await wait(young * 1000);
    const buffer = this.ctx.createBuffer(1, sound.length, this.ctx.sampleRate);
    buffer.copyToChannel(sound, 0);
    const voice = new AudioBufferSourceNode(this.ctx, { buffer });
    voice.connect(this.outside);
    this.voice = voice;
    await new Promise<void>((done) => {
      voice.onended = () => done();
      voice.start();
      // In case the system swallows the event.
      setTimeout(done, buffer.duration * 1000 + 1500);
    });
    if (this.voice === voice) this.voice = null;
    if (reopen) void this.reopen();
    this.playing = false;
  }

  private async reopen(): Promise<void> {
    const start = performance.now();
    if (nav.audioSession) nav.audioSession.type = 'play-and-record';
    const stream = await this.open();
    const took = (performance.now() - start) / 1000 + 0.15;
    // Quick to become careful, slow to become bold.
    this.deafFor = Math.min(1.4, Math.max(took, this.deafFor * 0.7 + took * 0.3));
    this.attach(stream);
  }

  /** Systems pause the sound at will: calls, other apps, new devices. */
  private async running(): Promise<void> {
    if (this.ctx.state !== 'running') await Promise.race([this.ctx.resume().catch(() => undefined), wait(1000)]);
  }

  hush(): void {
    this.voice?.stop();
  }

  spectrum(out: Float32Array): void {
    if (!this.ctx || (!this.playing && !this.source)) {
      out.fill(0);
      return;
    }
    (this.playing ? this.outside : this.inside).getFloatFrequencyData(this.db as Float32Array<ArrayBuffer>);
    const step = this.ctx.sampleRate / 2048;
    for (let i = 0; i < BINS; i++) {
      const at = hzAt(i) / step;
      const k = Math.min(1022, Math.floor(at));
      this.warped[i] = this.db[k] + (this.db[k + 1] - this.db[k]) * (at - k);
    }
    this.scales[+this.playing].apply(this.warped, out);
  }

  async wake(): Promise<void> {
    if (!this.ctx) return;
    await this.running();
    const ended = this.stream?.getAudioTracks().some((t) => t.readyState === 'ended');
    if (ended && !this.playing) {
      this.detach();
      this.attach(await this.open());
    }
  }
}

/** Imaginary air between pages of the same browser, for demos and tests. */
export class VirtualAir implements Air {
  readonly inRate = 48000;
  readonly outRate = 48000;
  readonly hears = true;
  readonly deafFor = 0;
  onears: ((rate: number) => void) | null = null;
  playing = false;
  private readonly wire: BroadcastChannel;
  private readonly me = Math.random();
  private readonly arriving: { at: number; sound: Float32Array }[] = [];
  private recent: Float32Array = new Float32Array(512);
  private voice: { sound: Float32Array; since: number; done: () => void } | null = null;
  private readonly scale = new Scale();
  private readonly waves: Float32Array;

  constructor(room: string) {
    this.wire = new BroadcastChannel(`sedov-air-${room}`);
    this.waves = new Float32Array(BINS * 512 * 2);
    for (let i = 0; i < BINS; i++) {
      for (let n = 0; n < 512; n++) {
        const window = Math.sin((Math.PI * (n + 0.5)) / 512) ** 2;
        const phase = (2 * Math.PI * hzAt(i) * n) / 48000;
        this.waves[(i * 512 + n) * 2] = Math.cos(phase) * window;
        this.waves[(i * 512 + n) * 2 + 1] = Math.sin(phase) * window;
      }
    }
  }

  powerOn(): Promise<MessagePort> {
    const wire = new MessageChannel();
    const start = performance.now();
    let sent = 0;
    this.wire.onmessage = ({ data }) => {
      if (data.stop) {
        for (const a of this.arriving) a.sound = a.sound.subarray(0, Math.max(0, sent - a.at));
      } else {
        // About what a sound card adds on the way out and in.
        this.arriving.push({ at: sent + 4800, sound: data.sound });
      }
    };
    setInterval(() => {
      const due = Math.floor(((performance.now() - start) / 1000) * 48000);
      while (sent + 960 <= due) {
        const chunk = new Float32Array(960);
        for (let i = 0; i < 960; i++) chunk[i] = (Math.random() - 0.5) * 0.002;
        for (const { at, sound } of this.arriving) {
          for (let i = 0; i < 960; i++) chunk[i] += (sound[sent + i - at] ?? 0) * 0.25 + (sound[sent + i - at - 397] ?? 0) * 0.06;
        }
        sent += 960;
        this.recent = chunk.slice(0, 512);
        wire.port1.postMessage(chunk, [chunk.buffer]);
      }
      while (this.arriving.length && this.arriving[0].at + this.arriving[0].sound.length + 400 < sent) this.arriving.shift();
    }, 10);
    return Promise.resolve(wire.port2);
  }

  async play(sound: Float32Array<ArrayBuffer>): Promise<void> {
    this.playing = true;
    this.wire.postMessage({ from: this.me, sound });
    await new Promise<void>((done) => {
      this.voice = { sound, since: performance.now(), done };
      setTimeout(done, (sound.length / 48000) * 1000);
    });
    this.voice = null;
    this.playing = false;
  }

  hush(): void {
    this.wire.postMessage({ stop: true });
    this.voice?.done();
  }

  spectrum(out: Float32Array): void {
    let x = this.recent;
    if (this.voice) {
      const at = Math.floor(((performance.now() - this.voice.since) / 1000) * 48000);
      x = this.voice.sound.subarray(at, at + 512);
    }
    const db = new Array<number>(BINS).fill(-120);
    for (let i = 0; i < BINS && x.length === 512; i++) {
      let [re, im] = [0, 0];
      for (let n = 0; n < 512; n++) {
        re += x[n] * this.waves[(i * 512 + n) * 2];
        im += x[n] * this.waves[(i * 512 + n) * 2 + 1];
      }
      db[i] = 10 * Math.log10(re * re + im * im + 1e-12) - 30;
    }
    this.scale.apply(db, out);
  }

  wake(): Promise<void> {
    return Promise.resolve();
  }
}
