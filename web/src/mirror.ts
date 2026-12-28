/**
 * The mirror: sound made visible.
 *
 * Schlieren photography shows disturbances in clear air by their edges, in a
 * round mirror. This does the same with what the phone plays or hears at this
 * moment: the angle is the frequency, the radius is time. Rings leave the
 * centre the way a blast wave does, r ~ t^(2/5), which Leonid Sedov worked
 * out; when something arrives they run inwards instead, and what they bring
 * takes shape in the middle.
 */
import { BANDS } from './core.ts';
import { BINS, place, type Air } from './air.ts';

const ROWS = 128;
/** Rows of history per second. */
const PACE = 40;

export type Mood = 'off' | 'listening' | 'sending' | 'receiving';

const VERTEX = `#version 300 es
in vec2 at; out vec2 p;
void main() { p = at; gl_Position = vec4(at, 0., 1.); }`;

const FRAGMENT = `#version 300 es
precision highp float;
in vec2 p; out vec4 o;
uniform float px, time, head, power, inward, flow, light, shown;
uniform vec3 tint;
uniform vec2 fit;
uniform sampler2D waves, picture;

float hash(vec2 q) { q = fract(q * vec2(123.34, 345.45)); q += dot(q, q + 34.345); return fract(q.x * q.y); }
float noise(vec2 q) {
  vec2 i = floor(q), f = fract(q); f = f * f * f * (f * (f * 6. - 15.) + 10.);
  return mix(mix(hash(i), hash(i + vec2(1, 0)), f.x), mix(hash(i + vec2(0, 1)), hash(i + 1.), f.x), f.y);
}
/* Warm air rising. */
float air(vec2 q) {
  vec2 r = q * vec2(2.1, 1.25) - vec2(0., time * .16);
  float w = noise(r * 1.3 + time * .05);
  return noise(r * 1.7 + vec2(w * 2.2, w * 1.1)) * .7 + noise(r * 4.1 + vec2(w * 3.1, -time * .1)) * .3;
}
float ring(float a, float age) {
  float row = head - age * ${(ROWS * 0.94).toFixed(1)};
  float v = texture(waves, vec2(a, row / ${ROWS}.)).r;
  return v * smoothstep(1., .72, age);
}
float wave(vec2 q) {
  float r = min(length(q), 1.);
  float a = atan(q.x, q.y) / 6.2831853 + .5;
  float t = pow(r, 2.5);
  float v = 0.;
  if (inward < 1.) v += (1. - inward) * ring(a, t) * smoothstep(.0, .1, r);
  if (inward > 0.) v += inward * ring(a, 1. - pow(r, 1.5)) * smoothstep(.02, .3, r);
  return v;
}
void main() {
  float r = length(p);
  if (r > 1.) { o = vec4(0.); return; }
  /* The knife edge: only changes in this direction are seen. */
  vec2 k = normalize(vec2(-.62, .78));
  float d = 2.2 * px;
  float w = wave(p + k * d) - wave(p - k * d);
  float turbulence = air(p + k * .012) - air(p - k * .012);
  float s = turbulence * flow * 9. + w * 1.5;
  float energy = wave(p);
  float l = .5 + .5 * s / (1. + abs(s));
  vec3 low = mix(vec3(.012, .015, .017), vec3(.36, .39, .39), light);
  vec3 mid = mix(vec3(.105, .118, .122), vec3(.755, .772, .756), light);
  vec3 high = mix(vec3(.96, .955, .92), vec3(1.), light);
  vec3 c = l < .5 ? mix(low, mid, smoothstep(0., 1., l * 2.)) : mix(mid, high, pow(l * 2. - 1., 1.15));
  c = mix(c, c * mix(vec3(1.), tint * 1.55, .85), clamp(abs(w) * 2.2 + energy * .3, 0., 1.) * (1. - light * .25));
  if (shown > 0.) {
    vec2 uv = p * fit * .5 + .5 + k * s * .006;
    vec3 image = texture(picture, vec2(uv.x, 1. - uv.y)).rgb;
    c = mix(c, image * (.72 + .56 * l), shown * smoothstep(1., .97, r));
  }
  c *= mix(1., .5, smoothstep(.55, 1., r) * (1. - light * .55));
  c = mix(mix(low, mid, .35), c, power);
  c += (hash(gl_FragCoord.xy * .37 + fract(time)) - .5) * .018;
  /* The rim catches the light. */
  float rim = smoothstep(1. - 3.5 * px, 1. - 1.5 * px, r);
  c = mix(c, mix(vec3(.30, .32, .32), vec3(.5, .53, .52), light), rim * .8);
  float edge = smoothstep(1., 1. - 1.6 * px, r);
  o = vec4(c * edge, edge);
}`;

const HOT = { dark: [1.0, 0.42, 0.24], light: [0.95, 0.34, 0.14] };
const COLD = { dark: [0.42, 0.85, 0.94], light: [0.1, 0.56, 0.68] };
const CALM = { dark: [0.92, 0.93, 0.88], light: [0.8, 0.84, 0.82] };

export class Mirror {
  mood: Mood = 'off';
  /** 0 to 1, or null for none. */
  progress: number | null = null;
  /** Bits per carrier in each of the sub-bands. */
  bands: ArrayLike<number> | null = null;
  private readonly gl: WebGL2RenderingContext | null;
  /** For phones without WebGL, and what they show then. */
  private readonly plain: CanvasRenderingContext2D | null;
  private still: HTMLCanvasElement | null = null;
  private readonly rim: CanvasRenderingContext2D;
  private readonly at: Record<string, WebGLUniformLocation | null> = {};
  private readonly rows = new Uint8Array(BINS);
  private readonly spectrum = new Float32Array(BINS);
  private row = 0;
  private lastRow = 0;
  private values = { power: 0.45, inward: 0, flow: 1, shown: 0, tint: [0.92, 0.93, 0.88], bezel: 0 };
  private picture: { width: number; height: number } | null = null;
  private readonly calm = matchMedia('(prefers-reduced-motion: reduce)');
  private readonly dark = matchMedia('(prefers-color-scheme: dark)');
  private lastFrame = 0;
  private slow = 0;
  private sharpness = Math.min(2, devicePixelRatio || 1);
  private resized = true;
  private readonly glass: HTMLCanvasElement;
  private readonly bezel: HTMLCanvasElement;

  air: Air | null = null;

  constructor(glass: HTMLCanvasElement, bezel: HTMLCanvasElement) {
    this.glass = glass;
    this.bezel = bezel;
    this.rim = bezel.getContext('2d')!;
    this.gl = glass.getContext('webgl2', { alpha: true, premultipliedAlpha: true, antialias: false });
    if (this.gl) this.prepare(this.gl);
    this.plain = this.gl ? null : glass.getContext('2d');
    new ResizeObserver(() => (this.resized = true)).observe(glass);
    glass.addEventListener('webglcontextlost', (e) => e.preventDefault());
    glass.addEventListener('webglcontextrestored', () => this.gl && this.prepare(this.gl));
    requestAnimationFrame(this.draw);
  }

  private prepare(gl: WebGL2RenderingContext): void {
    const program = gl.createProgram()!;
    for (const [type, source] of [[gl.VERTEX_SHADER, VERTEX], [gl.FRAGMENT_SHADER, FRAGMENT]] as const) {
      const shader = gl.createShader(type)!;
      gl.shaderSource(shader, source);
      gl.compileShader(shader);
      if (!gl.getShaderParameter(shader, gl.COMPILE_STATUS)) console.error(gl.getShaderInfoLog(shader));
      gl.attachShader(program, shader);
    }
    gl.linkProgram(program);
    gl.useProgram(program);
    for (const name of ['px', 'time', 'head', 'power', 'inward', 'flow', 'light', 'shown', 'tint', 'fit', 'waves', 'picture']) {
      this.at[name] = gl.getUniformLocation(program, name);
    }
    gl.bindBuffer(gl.ARRAY_BUFFER, gl.createBuffer());
    gl.bufferData(gl.ARRAY_BUFFER, new Float32Array([-1, -1, 3, -1, -1, 3]), gl.STATIC_DRAW);
    gl.enableVertexAttribArray(0);
    gl.bindAttribLocation(program, 0, 'at');
    gl.vertexAttribPointer(gl.getAttribLocation(program, 'at'), 2, gl.FLOAT, false, 0, 0);
    gl.pixelStorei(gl.UNPACK_ALIGNMENT, 1);
    for (const unit of [0, 1]) {
      gl.activeTexture(gl.TEXTURE0 + unit);
      gl.bindTexture(gl.TEXTURE_2D, gl.createTexture());
      gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, gl.LINEAR);
      gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MAG_FILTER, gl.LINEAR);
      gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_S, gl.CLAMP_TO_EDGE);
      gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_T, unit === 0 ? gl.REPEAT : gl.CLAMP_TO_EDGE);
    }
    gl.activeTexture(gl.TEXTURE0);
    gl.texImage2D(gl.TEXTURE_2D, 0, gl.R8, BINS, ROWS, 0, gl.RED, gl.UNSIGNED_BYTE, new Uint8Array(BINS * ROWS));
    gl.uniform1i(this.at.waves, 0);
    gl.uniform1i(this.at.picture, 1);
  }

  /** Show a picture in the middle, or `null` for none. */
  show(picture: ImageData | ImageBitmap | null): void {
    if (picture && this.gl) {
      const gl = this.gl;
      gl.activeTexture(gl.TEXTURE1);
      gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA, gl.RGBA, gl.UNSIGNED_BYTE, picture);
      gl.activeTexture(gl.TEXTURE0);
    } else if (picture) {
      this.still = Object.assign(document.createElement('canvas'), { width: picture.width, height: picture.height });
      const c = this.still.getContext('2d')!;
      if (picture instanceof ImageData) c.putImageData(picture, 0, 0);
      else c.drawImage(picture, 0, 0);
    }
    this.picture = picture && { width: picture.width, height: picture.height };
  }

  /** Clears both canvases, so only call this right before drawing. */
  private resize(): void {
    this.resized = false;
    const size = this.glass.clientWidth;
    this.glass.width = this.glass.height = Math.max(2, Math.round(size * this.sharpness));
    const around = this.bezel.clientWidth;
    const scale = Math.min(3, devicePixelRatio || 1);
    this.bezel.width = this.bezel.height = Math.max(2, Math.round(around * scale));
  }

  private readonly draw = (ms: number): void => {
    requestAnimationFrame(this.draw);
    // With nothing going on, half the pictures will do, and the battery lasts.
    const idle = this.mood === 'off' || this.mood === 'listening';
    if (document.hidden || (idle && ms - this.lastFrame < 30)) return;
    const seconds = Math.min(0.1, (ms - this.lastFrame) / 1000);
    this.lastFrame = ms;
    // Weak graphics chips get fewer pixels to fill.
    if (!idle) this.slow = this.slow * 0.95 + (seconds > 0.028 ? 0.05 : 0);
    if (this.slow > 0.6 && this.sharpness > 0.8) {
      this.sharpness *= 0.75;
      this.slow = 0;
      this.resized = true;
    }
    if (this.resized) this.resize();

    const v = this.values;
    const theme = this.dark.matches ? 'dark' : 'light';
    const goal = {
      power: this.mood === 'off' ? 0.5 : 1,
      inward: this.mood === 'receiving' ? 1 : 0,
      flow: idle ? 1 : 0.35,
      shown: this.picture ? 1 : 0,
      bezel: this.mood === 'off' ? 0.35 : 1,
    };
    const ease = 1 - Math.exp(-seconds * 5);
    for (const key of ['power', 'inward', 'flow', 'shown', 'bezel'] as const) {
      v[key] += (goal[key] - v[key]) * ease;
      if (Math.abs(goal[key] - v[key]) < 0.002) v[key] = goal[key];
    }
    const tint = (this.mood === 'sending' ? HOT : this.mood === 'receiving' ? COLD : CALM)[theme];
    v.tint = v.tint.map((t, i) => t + (tint[i] - t) * ease);

    if (this.air && ms - this.lastRow > 1000 / PACE) {
      this.lastRow = Math.max(this.lastRow + 1000 / PACE, ms - 100);
      this.air.spectrum(this.spectrum);
      this.row = (this.row + 1) % ROWS;
      for (let i = 0; i < BINS; i++) {
        // Nothing at the seam, where the lowest meets the highest.
        const seam = Math.min(1, i / 10, (BINS - 1 - i) / 6);
        this.rows[i] = 255 * this.spectrum[i] * seam;
      }
      if (this.gl) this.gl.texSubImage2D(this.gl.TEXTURE_2D, 0, 0, this.row, BINS, 1, this.gl.RED, this.gl.UNSIGNED_BYTE, this.rows);
    }

    const gl = this.gl;
    if (gl && !gl.isContextLost()) {
      gl.viewport(0, 0, this.glass.width, this.glass.height);
      gl.uniform1f(this.at.px, 2 / this.glass.width);
      gl.uniform1f(this.at.time, this.calm.matches ? 12 : (ms / 1000) % 3600);
      gl.uniform1f(this.at.head, this.row + 0.5 + Math.min(1, ((ms - this.lastRow) * PACE) / 1000) - 1);
      gl.uniform1f(this.at.power, v.power);
      gl.uniform1f(this.at.inward, v.inward);
      gl.uniform1f(this.at.flow, v.flow);
      gl.uniform1f(this.at.light, theme === 'light' ? 1 : 0);
      gl.uniform1f(this.at.shown, v.shown);
      gl.uniform3fv(this.at.tint, v.tint);
      if (this.picture) {
        const { width, height } = this.picture;
        const side = Math.min(width, height);
        gl.uniform2f(this.at.fit, side / width, side / height);
      }
      gl.drawArrays(gl.TRIANGLES, 0, 3);
    }
    if (this.plain) this.drawPlain(this.plain, theme);
    this.drawBezel(theme);
  };

  /** A simpler glass: the sound as a line around it. */
  private drawPlain(c: CanvasRenderingContext2D, theme: 'dark' | 'light'): void {
    const size = this.glass.width;
    const r = size / 2;
    const tint = this.values.tint.map((t) => Math.round(255 * Math.min(1, t))).join(',');
    c.clearRect(0, 0, size, size);
    c.save();
    c.translate(r, r);
    c.beginPath();
    c.arc(0, 0, r, 0, 2 * Math.PI);
    c.clip();
    const glow = c.createRadialGradient(0, 0, 0, 0, 0, r);
    glow.addColorStop(0, `rgba(${tint},${theme === 'dark' ? 0.02 : 0.3})`);
    glow.addColorStop(1, `rgba(${tint},${theme === 'dark' ? 0.18 : 0.7})`);
    c.fillStyle = glow;
    c.fillRect(-r, -r, size, size);
    if (this.still) {
      const { width, height } = this.still;
      const side = Math.min(width, height);
      c.globalAlpha = this.values.shown;
      c.drawImage(this.still, (width - side) / 2, (height - side) / 2, side, side, -r, -r, size, size);
      c.globalAlpha = 1;
    }
    c.beginPath();
    for (let i = 0; i < BINS; i++) {
      const a = Math.PI * (0.5 + (2 * i) / BINS);
      const at = r * (0.64 + (0.28 * this.rows[i]) / 255);
      c.lineTo(Math.cos(a) * at, Math.sin(a) * at);
    }
    c.closePath();
    c.strokeStyle = `rgba(${theme === 'dark' ? tint : '16,19,20'},${0.6 * this.values.bezel})`;
    c.lineWidth = size / 200;
    c.stroke();
    c.restore();
  }

  /** The scale around the mirror: frequencies, and how much each carries. */
  private drawBezel(theme: 'dark' | 'light'): void {
    const c = this.rim;
    const size = this.bezel.width;
    const unit = size / this.bezel.clientWidth;
    const [mid, inner] = [size / 2, (this.glass.clientWidth / 2) * unit];
    const ink = theme === 'dark' ? '236,234,228' : '16,19,20';
    const tint = this.values.tint.map((t) => Math.round(255 * Math.min(1, t))).join(',');
    // The seam is at the bottom; from there it goes round clockwise.
    const angle = (a: number) => Math.PI * (0.5 + 2 * a);
    const small = this.glass.clientWidth < 140;
    c.clearRect(0, 0, size, size);
    c.save();
    c.translate(mid, mid);
    c.globalAlpha = this.values.bezel;

    for (let i = 0; i <= 80 && !small; i++) {
      const hz = 250 * i;
      const major = [1000, 2000, 5000, 10000, 15000, 20000].includes(hz);
      if (hz > 5000 && hz % 500) continue;
      const a = angle(place(hz) * 0.985 + 0.0075);
      const [from, to] = [inner + 5 * unit, inner + (major ? 13 : 8) * unit];
      // While something is on the air, the sub-bands take the place of the scale.
      if (!this.bands) {
        c.strokeStyle = `rgba(${ink},${major ? 0.7 : 0.26})`;
        c.lineWidth = unit;
        c.beginPath();
        c.moveTo(Math.cos(a) * from, Math.sin(a) * from);
        c.lineTo(Math.cos(a) * to, Math.sin(a) * to);
        c.stroke();
      }
      if (major) {
        c.fillStyle = `rgba(${ink},.62)`;
        c.font = `${9.5 * unit}px "Martian Mono Variable", monospace`;
        c.textAlign = 'center';
        c.textBaseline = 'middle';
        const r = inner + 24 * unit;
        c.fillText(`${hz / 1000}k`, Math.cos(a) * r, Math.sin(a) * r);
      }
    }
    if (this.bands && !small) {
      for (let b = 0; b < BANDS; b++) {
        const bits = this.bands[b];
        if (!bits) continue;
        const [lo, hi] = [937.5 + b * 562.5, 937.5 + (b + 1) * 562.5].map((hz) => angle(place(hz) * 0.985 + 0.0075));
        c.strokeStyle = `rgba(${tint},${0.35 + bits * 0.08})`;
        c.lineWidth = (1 + bits * 0.75) * unit;
        c.beginPath();
        c.arc(0, 0, inner + (6.5 + bits * 0.375) * unit, lo + 0.008, hi - 0.008);
        c.stroke();
      }
    }
    if (this.progress !== null) {
      const r = inner + 1.5 * unit;
      c.lineWidth = 3 * unit;
      c.strokeStyle = `rgba(${tint},.22)`;
      c.beginPath();
      c.arc(0, 0, r, 0, 2 * Math.PI);
      c.stroke();
      c.strokeStyle = `rgb(${tint})`;
      c.lineCap = 'round';
      c.beginPath();
      c.arc(0, 0, r, -Math.PI / 2, -Math.PI / 2 + 2 * Math.PI * Math.max(0.004, Math.min(1, this.progress)));
      c.stroke();
    }
    c.restore();
  }
}
