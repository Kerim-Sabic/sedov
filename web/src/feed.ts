/** The list of everything sent and received. */
import { clock, extension, size, took } from './format.ts';
import type { Item } from './store.ts';

export interface Deeds {
  open(item: Item): void;
  copy(item: Item): void;
  keep(item: Item): void;
  again(item: Item): void;
  remove(item: Item): void;
}

export const icon = (name: string): SVGSVGElement => {
  const svg = document.createElementNS('http://www.w3.org/2000/svg', 'svg');
  const use = document.createElementNS('http://www.w3.org/2000/svg', 'use');
  use.setAttribute('href', `#i-${name}`);
  svg.setAttribute('aria-hidden', 'true');
  svg.append(use);
  return svg;
};

const el = <K extends keyof HTMLElementTagNameMap>(tag: K, className = '', ...children: (Node | string)[]) => {
  const node = document.createElement(tag);
  if (className) node.className = className;
  node.append(...children);
  return node;
};

/** Text with its links made clickable. Everything else stays plain text. */
function linked(text: string): (Node | string)[] {
  const out: (Node | string)[] = [];
  let at = 0;
  for (const m of text.matchAll(/https?:\/\/[^\s<>"']+/g)) {
    const url = m[0].replace(/[.,;:!?)\]]+$/, '');
    const a = el('a', '', url);
    a.href = url;
    a.target = '_blank';
    a.rel = 'noopener noreferrer';
    out.push(text.slice(at, m.index), a);
    at = m.index + url.length;
  }
  out.push(text.slice(at));
  return out;
}

export function label(item: Item): string {
  if (item.kind === 'text') return 'Message';
  return item.name || (item.kind === 'picture' ? 'Photo' : 'File');
}

function state(item: Item, progress: number | null): string {
  const percent = progress === null ? '' : `, ${Math.floor(progress * 100)}%`;
  switch (item.state) {
    case 'preparing':
      return 'Preparing';
    case 'queued':
      return 'Waiting for its turn';
    case 'sending':
      return `Sending${percent}`;
    case 'delivered':
      return 'Delivered';
    case 'played':
      return 'Played to all';
    case 'unanswered':
      return 'Nobody answered';
    case 'stopped':
      return 'Stopped';
    case 'receiving':
      return `Receiving${percent}`;
    case 'received':
      return 'Received';
    case 'stalled':
      return 'Interrupted';
  }
}

/** The rest of the line: how much, how long, when. */
function facts(item: Item): string {
  const time = item.took ? ` in ${took(item.took)}` : '';
  if (item.kind === 'text') return `${time}${item.took ? ', ' : ' '}${clock(item.at)}`;
  return item.size ? `, ${size(item.size)}${time}` : '';
}

export class Feed {
  private readonly rows = new Map<string, HTMLElement>();
  private readonly urls = new Map<string, string>();
  private readonly root: HTMLElement;
  private readonly deeds: Deeds;

  constructor(root: HTMLElement, deeds: Deeds) {
    this.root = root;
    this.deeds = deeds;
  }

  get empty(): boolean {
    return this.rows.size === 0;
  }

  /** How far something under way has got, 0 to 1. */
  progress(item: Item, progress: number | null): void {
    const says = state(item, progress);
    const at = this.rows.get(item.id)?.querySelector('.state');
    if (at && at.textContent !== says) at.textContent = says;
  }

  /** Add an item at the top, or show its new state. */
  update(item: Item): void {
    const old = this.rows.get(item.id);
    const shape = [item.state, item.name, item.size, item.text?.length, item.thumb?.size].join('|');
    if (old?.dataset.shape === shape) return;
    const row = this.row(item);
    row.dataset.shape = shape;
    this.rows.set(item.id, row);
    if (old) {
      row.style.animation = 'none';
      old.replaceWith(row);
    } else this.root.prepend(row);
  }

  remove(id: string): void {
    this.rows.get(id)?.remove();
    this.rows.delete(id);
    const url = this.urls.get(id);
    if (url) URL.revokeObjectURL(url);
    this.urls.delete(id);
  }

  /** Point out an item that is already here. */
  flash(id: string): void {
    const row = this.rows.get(id);
    if (!row) return;
    row.scrollIntoView({ block: 'nearest', behavior: 'smooth' });
    row.style.animation = '';
    row.classList.remove('flash');
    void row.offsetWidth;
    row.classList.add('flash');
  }

  private row(item: Item): HTMLElement {
    const words = el('span', 'words', el('span', 'state', state(item, null)), facts(item));
    const meta = el('div', 'meta', icon(item.incoming ? 'in' : 'out'), words);
    meta.title = new Date(item.at).toLocaleString();
    const row = el('article', `item ${item.kind === 'text' ? 'text' : ''} ${item.incoming ? 'in' : 'out'}`);
    if (item.kind === 'text') {
      row.append(el('div', '', el('div', 'said', ...linked(item.text || '…')), meta));
    } else {
      const face = el('button', 'face');
      face.type = 'button';
      face.disabled = !item.blob;
      face.setAttribute('aria-label', `Open ${label(item)}`);
      face.onclick = () => this.deeds.open(item);
      if (item.thumb) {
        const img = el('img');
        img.alt = '';
        const before = this.urls.get(item.id);
        img.src = URL.createObjectURL(item.thumb);
        this.urls.set(item.id, img.src);
        if (before) setTimeout(() => URL.revokeObjectURL(before), 1000);
        face.append(img);
      } else {
        const ext = extension(item.name);
        face.append(ext ? el('span', 'ext', ext) : icon('file'));
      }
      row.append(face, el('div', '', el('div', 'name', label(item)), meta));
    }
    row.append(this.buttons(item));
    return row;
  }

  private buttons(item: Item): HTMLElement {
    const deeds = el('div', 'deeds');
    const add = (name: string, says: string, act: (i: Item) => void) => {
      const b = el('button', '', icon(name));
      b.type = 'button';
      b.setAttribute('aria-label', `${says}: ${item.kind === 'text' ? (item.text ?? '').slice(0, 40) : label(item)}`);
      b.title = says;
      b.onclick = () => act.call(this.deeds, item);
      deeds.append(b);
    };
    const busy = ['preparing', 'queued', 'sending', 'receiving'].includes(item.state);
    if (busy) return deeds;
    if (item.incoming && item.state === 'received') {
      if (item.kind === 'text') add('copy', 'Copy', this.deeds.copy);
      else add('save', 'Save', this.deeds.keep);
    }
    if (!item.incoming) add('again', 'Send again', this.deeds.again);
    add('trash', 'Delete', this.deeds.remove);
    return deeds;
  }
}
