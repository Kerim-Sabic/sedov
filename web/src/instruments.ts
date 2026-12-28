/** What the receiver sees, for the curious: all of it is measured. */
import { BANDS, ECHO, type View } from './core.ts';

export class Instruments {
  private readonly dots: HTMLCanvasElement;
  private readonly bars: HTMLCanvasElement;
  private readonly tail: HTMLCanvasElement;
  private readonly root: HTMLElement;
  private readonly notes: HTMLElement[] = [];
  private view: View | null = null;

  constructor(root: HTMLElement) {
    this.root = root;
    const figure = (label: string) => {
      const [f, c, t] = [document.createElement('figure'), document.createElement('canvas'), document.createElement('figcaption')];
      c.setAttribute('aria-hidden', 'true');
      t.textContent = label;
      this.notes.push(t);
      f.append(c, t);
      root.append(f);
      return c;
    };
    this.dots = figure('Tones as they arrive');
    this.bars = figure('Clarity, 1 to 20 kHz');
    this.tail = figure('Echoes in the room');
  }

  show(view: View): void {
    this.view = view;
    this.draw();
  }

  get seen(): boolean {
    return this.view !== null;
  }

  /** Also needed after a change of size or colours. */
  draw(): void {
    if (this.root.hidden) return;
    const style = getComputedStyle(this.root);
    const [ink, tint] = [style.getPropertyValue('--fg').trim(), style.getPropertyValue('--cold').trim()];
    const v = this.view;
    this.drawDots(v?.points ?? new Float32Array(0), ink, tint);
    this.drawBars(v, ink, tint);
    this.drawTail(v?.echo ?? new Float32Array(ECHO).fill(-60), ink, tint);
    if (!v) return;
    const best = v.map.reduce((m, b) => Math.max(m, b), 0);
    const clear = v.map.reduce((sum, bits, b) => sum + (bits ? v.snr[b] : 0), 0) / Math.max(1, v.map.filter((b) => b > 0).length);
    this.notes[0].textContent = `${2 ** best} states per tone`;
    this.notes[1].textContent = `Clarity ${Math.round(clear)} dB, 1 to 20 kHz`;
    this.notes[2].textContent = `Echoes over ${Math.round((ECHO * 16) / 48)} ms`;
  }

  private context(canvas: HTMLCanvasElement): [CanvasRenderingContext2D, number, number] {
    const scale = Math.min(3, devicePixelRatio || 1);
    const [w, h] = [canvas.clientWidth, canvas.clientHeight];
    if (canvas.width !== Math.round(w * scale) || canvas.height !== Math.round(h * scale)) {
      canvas.width = Math.round(w * scale);
      canvas.height = Math.round(h * scale);
    }
    const c = canvas.getContext('2d')!;
    c.setTransform(scale, 0, 0, scale, 0, 0);
    c.globalAlpha = 1;
    c.clearRect(0, 0, w, h);
    return [c, w, h];
  }

  private drawDots(points: Float32Array, ink: string, tint: string): void {
    const [c, w, h] = this.context(this.dots);
    c.fillStyle = ink;
    c.globalAlpha = 0.12;
    c.fillRect(0, h / 2, w, 1);
    c.fillRect(w / 2, 0, 1, h);
    c.fillStyle = tint;
    c.globalAlpha = 0.85;
    for (let i = 0; i < points.length; i += 2) {
      const [x, y] = [points[i] / 1.65, points[i + 1] / 1.65];
      if (Math.abs(x) > 1 || Math.abs(y) > 1) continue;
      c.beginPath();
      c.arc((w / 2) * (1 + x), (h / 2) * (1 - y), 1.3, 0, 7);
      c.fill();
    }
  }

  private drawBars(v: View | null, ink: string, tint: string): void {
    const [c, w, h] = this.context(this.bars);
    const step = w / BANDS;
    for (let b = 0; b < BANDS; b++) {
      const used = v !== null && v.map[b] > 0;
      const tall = Math.max(0.02, Math.min(1, (v?.snr[b] ?? 0) / 45));
      c.fillStyle = used ? tint : ink;
      c.globalAlpha = used ? 0.45 + v.map[b] * 0.07 : 0.25;
      c.fillRect(b * step + 0.75, h * (1 - tall), step - 1.5, h * tall);
    }
  }

  private drawTail(echo: Float32Array, ink: string, tint: string): void {
    const [c, w, h] = this.context(this.tail);
    const y = (db: number) => h - 1 - (h - 2) * Math.max(0, 1 + db / 60);
    c.beginPath();
    c.moveTo(0, h);
    for (let i = 0; i < ECHO; i++) c.lineTo((i * w) / (ECHO - 1), y(echo[i]));
    c.lineTo(w, h);
    c.fillStyle = tint;
    c.globalAlpha = 0.28;
    c.fill();
    c.beginPath();
    for (let i = 0; i < ECHO; i++) c.lineTo((i * w) / (ECHO - 1), y(echo[i]));
    c.strokeStyle = tint;
    c.globalAlpha = 1;
    c.lineWidth = 1.25;
    c.stroke();
    c.fillStyle = ink;
    c.globalAlpha = 0.2;
    c.fillRect(0, h - 1, w, 1);
  }
}
