/** Everything sent and received, kept on this phone only. */

export type State =
  | 'preparing'
  | 'queued'
  | 'sending'
  | 'delivered'
  | 'played'
  | 'unanswered'
  | 'stopped'
  | 'receiving'
  | 'received'
  | 'stalled';

export interface Item {
  id: string;
  incoming: boolean;
  kind: 'text' | 'file' | 'picture';
  state: State;
  at: number;
  /** Name in the protocol; the same content always has the same. */
  session: number;
  name: string;
  mime: string;
  /** Bytes of the content itself, and of what goes over the air. */
  size: number;
  sealed: number;
  text?: string;
  /** The content, or for pictures an ordinary image made from it. */
  blob?: Blob;
  /** For things sent: ready to be sent again. */
  parcel?: Uint8Array<ArrayBuffer>;
  /** Small image for the list. */
  thumb?: Blob;
  /** Seconds it took. */
  took?: number;
}

const NAME = 'sedov';
let db: Promise<IDBDatabase> | null = null;

function open(): Promise<IDBDatabase> {
  db ??= new Promise((resolve, reject) => {
    const r = indexedDB.open(NAME, 1);
    r.onupgradeneeded = () => r.result.createObjectStore('items', { keyPath: 'id' });
    r.onsuccess = () => resolve(r.result);
    r.onerror = () => reject(r.error);
  });
  return db;
}

async function run<T>(mode: IDBTransactionMode, f: (s: IDBObjectStore) => IDBRequest<T>): Promise<T | undefined> {
  try {
    const store = (await open()).transaction('items', mode).objectStore('items');
    return await new Promise((resolve, reject) => {
      const r = f(store);
      r.onsuccess = () => resolve(r.result);
      r.onerror = () => reject(r.error);
    });
  } catch {
    // Private windows may refuse to store anything. The app works without.
    return undefined;
  }
}

export const store = {
  all: async (): Promise<Item[]> => ((await run('readonly', (s) => s.getAll())) ?? []).sort((a, b) => b.at - a.at),
  put: (item: Item) => run('readwrite', (s) => s.put(item)),
  remove: (id: string) => run('readwrite', (s) => s.delete(id)),
  clear: () => run('readwrite', (s) => s.clear()),
};
