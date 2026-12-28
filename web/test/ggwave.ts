/**
 * ggwave in the same simulated rooms that `sedov bench` uses: how many bytes
 * per second really arrive. Build the command line tool first:
 * cargo build --release -p sedov-cli
 *
 * Run: node test/ggwave.ts [rooms]
 */
import { execFile } from 'node:child_process';
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { promisify } from 'node:util';
// @ts-expect-error: comes without types
import factory from 'ggwave';

const run = promisify(execFile);
const tool = fileURLToPath(new URL(`../../target/release/sedov${process.platform === 'win32' ? '.exe' : ''}`, import.meta.url));
const folder = mkdtempSync(join(tmpdir(), 'ggwave-'));
const rooms = Number(process.argv[2] ?? 8);
const RATE = 48000;
/** The most that ggwave puts into one message. */
const PAYLOAD = 140;

const gg = await factory();
gg.disableLog?.();
const parameters = gg.getDefaultParameters();
parameters.sampleRateInp = RATE;
parameters.sampleRateOut = RATE;
const send = gg.init(parameters);
const names = Object.keys(gg.ProtocolId).filter((n) => /AUDIBLE_(NORMAL|FAST|FASTEST)$/.test(n));

function wav(sound: Int16Array): Buffer {
  const head = Buffer.alloc(44);
  head.write('RIFF', 0);
  head.writeUInt32LE(36 + sound.byteLength, 4);
  head.write('WAVEfmt ', 8);
  head.writeUInt32LE(16, 16);
  head.writeUInt16LE(1, 20);
  head.writeUInt16LE(1, 22);
  head.writeUInt32LE(RATE, 24);
  head.writeUInt32LE(2 * RATE, 28);
  head.writeUInt16LE(2, 32);
  head.writeUInt16LE(16, 34);
  head.write('data', 36);
  head.writeUInt32LE(sound.byteLength, 40);
  return Buffer.concat([head, Buffer.from(sound.buffer, sound.byteOffset, sound.byteLength)]);
}

/** Whether `payload` can be read from a recording. */
function heard(file: string, payload: Uint8Array): boolean {
  const data = readFileSync(file).subarray(44);
  const listen = gg.init(parameters);
  if (listen < 0) throw new Error('ggwave has no instances left');
  let ok = false;
  // In pieces, like a microphone delivers it, with some silence at the end.
  for (let at = 0; at < data.length / 2 + RATE && !ok; at += 1024) {
    // It takes and gives 32-bit floats here.
    const piece = Float32Array.from({ length: 1024 }, (_, i) => (2 * (at + i) + 2 <= data.length ? data.readInt16LE(2 * (at + i)) / 32768 : 0));
    const got = gg.decode(listen, new Int8Array(piece.buffer));
    ok = got.length > 0 && Buffer.from(got).equals(Buffer.from(payload));
  }
  gg.free(listen);
  return ok;
}

const print = console.log;
console.log = () => undefined;
print(`${PAYLOAD} bytes per message, ${rooms} simulated rooms, 40 dB of noise, phones in hand\n`);
print('distance   setting              sound      arrived   bytes per second');
for (const name of names) {
  const payload = new Uint8Array(PAYLOAD).map((_, i) => 33 + ((i * 7919) % 90));
  const raw = gg.encode(send, String.fromCharCode(...payload), gg.ProtocolId[name], 50).slice();
  const sound = Int16Array.from(new Float32Array(raw.buffer), (v) => Math.round(v * 32767));
  const seconds = sound.length / RATE;
  const played = join(folder, `${name}.wav`);
  writeFileSync(played, wav(sound));
  if (!heard(played, payload)) throw new Error(`${name}: ggwave cannot read its own clean sound, so this comparison is broken`);
  for (const distance of [0.05, 0.4, 1, 2.5]) {
    const results = await Promise.all(
      Array.from({ length: rooms }, async (_, seed) => {
        const out = join(folder, `${name}-${distance}-${seed}.wav`);
        await run(tool, ['room', played, out, '--distance', String(distance), '--seed', String(seed)]);
        return heard(out, payload);
      }),
    );
    const arrived = results.filter(Boolean).length;
    const short = name.replace('GGWAVE_PROTOCOL_', '').toLowerCase().replace('_', ' ');
    print(
      `${distance.toFixed(2).padStart(6)} m   ${short.padEnd(18)} ${seconds.toFixed(1).padStart(6)} s   ${String(arrived).padStart(5)}/${rooms}   ${((PAYLOAD / seconds) * (arrived / rooms)).toFixed(1).padStart(16)}`,
    );
  }
}
rmSync(folder, { recursive: true });
