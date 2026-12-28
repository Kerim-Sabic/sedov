/** The studio worker, as ordinary async functions. */
import type { FromStudio, Jobs, ToStudio } from './studio.worker.ts';

type Async = { [K in keyof Jobs]: (...args: Parameters<Jobs[K]>) => Promise<ReturnType<Jobs[K]>> };

export function openStudio(module: WebAssembly.Module): Async {
  const worker = new Worker(new URL('./studio.worker.ts', import.meta.url), { type: 'module', name: 'studio' });
  const waiting = new Map<number, { resolve: (v: never) => void; reject: (e: Error) => void }>();
  let next = 1;
  worker.postMessage({ type: 'start', module } satisfies ToStudio);
  worker.onmessage = ({ data }: MessageEvent<FromStudio>) => {
    const w = waiting.get(data.id);
    waiting.delete(data.id);
    if (data.error) w?.reject(new Error(data.error));
    else w?.resolve(data.result as never);
  };
  const run = (job: keyof Jobs, args: unknown[]) =>
    new Promise((resolve, reject) => {
      waiting.set(next, { resolve: resolve as (v: never) => void, reject });
      worker.postMessage({ id: next++, job, args } satisfies ToStudio);
    });
  return new Proxy({} as Async, { get: (_, job: keyof Jobs) => (...args: unknown[]) => run(job, args) });
}
