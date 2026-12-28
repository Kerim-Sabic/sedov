/** Heavy work without a deadline: packing, and developing pictures. */
import { Core, type Parcel } from './core.ts';

export interface Jobs {
  seal(parcel: Parcel): Uint8Array<ArrayBuffer>;
  open(bytes: Uint8Array, total: number): { parcel: Parcel; size: number } | null;
  /** Any beginning of the result is a picture, too. */
  develop(rgba: Uint8ClampedArray, width: number, height: number, budget: number): Uint8Array<ArrayBuffer>;
  show(picture: Uint8Array): ImageData | null;
}

export type ToStudio = { type: 'start'; module: WebAssembly.Module } | { id: number; job: keyof Jobs; args: unknown[] };
export type FromStudio = { id: number; result?: unknown; error?: string };

let core: Core;

const jobs: Jobs = {
  seal: (parcel) => core.seal(parcel),
  open: (bytes, total) => core.open(bytes, total),
  develop: (rgba, width, height, budget) => core.encodePicture(rgba, width, height, budget),
  show(picture) {
    const p = core.decodePicture(picture);
    return p && new ImageData(p.rgba, p.width, p.height);
  },
};

onmessage = ({ data }: MessageEvent<ToStudio>) => {
  if ('type' in data) {
    core = new Core(data.module);
    return;
  }
  try {
    const result = (jobs[data.job] as (...a: unknown[]) => unknown)(...data.args);
    postMessage({ id: data.id, result } satisfies FromStudio);
  } catch (error) {
    postMessage({ id: data.id, error: String(error) } satisfies FromStudio);
  }
};
