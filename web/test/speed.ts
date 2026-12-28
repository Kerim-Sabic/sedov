/** How much of real time the core needs in WebAssembly. Run: node test/speed.ts */
import { readFileSync } from 'node:fs';
import { Core } from '../src/core.ts';

{
  const path = new URL('../../target/wasm32-unknown-unknown/release/sedov_wasm.wasm', import.meta.url);
  const module = new WebAssembly.Module(readFileSync(path));
  const [a, b] = [new Core(module), new Core(module)];
  a.powerOn(48000, 48000);
  b.powerOn(48000, 48000);
  const body = new Uint8Array(40_000).map(() => Math.random() * 256);
  const empty = new Uint8Array(0);
  const parcel = a.seal({ kind: 'file', name: 'x.bin', mime: '', preview: empty, body });
  a.send(parcel, 0);
  let [now, heard, busy, worst, made] = [0, 0, 0, 0, 0];
  const talk = (from: Core, to: Core): boolean => {
    let t = performance.now();
    const sound = from.tick(now);
    if (!sound) return false;
    if (from === a) made = Math.max(made, performance.now() - t);
    const padded = new Float32Array(sound.length + 24000);
    padded.set(sound, 12000);
    for (let i = 0; i < padded.length; i++) padded[i] = padded[i] * 0.3 + (Math.random() - 0.5) * 0.004;
    for (let i = 0; i < padded.length; i += 960) {
      now += 0.02;
      t = performance.now();
      to.hear(padded.subarray(i, i + 960), now);
      const took = performance.now() - t;
      if (to === b) {
        busy += took;
        worst = Math.max(worst, took);
        heard += 20;
      }
    }
    from.played(now);
    return true;
  };
  let done = 0;
  for (let i = 0; i < 400 && !done; i++) {
    now += 0.02;
    talk(a, b);
    talk(b, a);
    for (let e = b.nextEvent(); e; e = b.nextEvent()) {
      if (e.type === 'received') {
        const p = b.open(e.content)!;
        if (p.parcel.body.length !== body.length || p.parcel.body.some((v, i) => v !== body[i])) throw new Error('damaged');
        done = now;
      }
    }
  }
  console.log(`${done ? `40 KB in ${done.toFixed(1)} s` : 'FAILED'}, listening takes ${((100 * busy) / heard).toFixed(1)}% of real time, longest pause ${worst.toFixed(0)} ms, making a sound ${made.toFixed(0)} ms`);
  if (!done) process.exitCode = 1;
}
