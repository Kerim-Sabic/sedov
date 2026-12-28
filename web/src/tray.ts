/** What is about to be sent: photos and files, and how long they may take. */
import type { Kind } from './core.ts';
import { icon } from './feed.ts';
import { about, extension, size } from './format.ts';
import { draw, pixelsOf, read, thumb } from './photo.ts';
import type { openStudio } from './studio.ts';

type Studio = ReturnType<typeof openStudio>;
type Bytes = Uint8Array<ArrayBuffer>;

/** Bytes a photo may have. More than this makes no visible difference. */
const [LEAST, MOST, USUAL] = [3_000, 140_000, 24_000];
/** What fits through at all; see `MAX_CONTENT` in the core. */
const LIMIT = 11_500_000;
const NOTHING: Bytes = new Uint8Array(0);

export interface Load {
  kind: Kind;
  name: string;
  mime: string;
  size: number;
  thumb?: Blob;
  /** Ready to be sent. */
  parcel: Promise<Bytes>;
}

interface Piece {
  file: File;
  node: HTMLElement;
  /** For photos: the pixels, and all of their developed form. */
  pixels?: ImageData;
  developed?: Promise<Bytes>;
  ready?: Bytes;
  /** For files: ready to be sent. */
  sealed?: Promise<Bytes>;
  length?: number;
  thumb?: Promise<Blob>;
}

export class Tray {
  private pieces: Piece[] = [];
  private budget = USUAL;
  private original = false;
  private drawing = false;
  private stale = false;
  private readonly list = document.createElement('div');
  private readonly time = document.createElement('div');
  private readonly headline = document.createElement('b');
  private readonly output = document.createElement('output');
  private readonly slider = document.createElement('input');
  private readonly ends = document.createElement('small');
  private readonly toggle = document.createElement('label');
  private readonly check = document.createElement('input');
  private readonly offer = document.createElement('span');
  private readonly root: HTMLElement;
  private readonly studio: Studio;
  /** Seconds to deliver parcels of these sizes, one after the other. */
  private readonly estimate: (sizes: number[]) => number;
  onchange: () => void = () => undefined;
  onrefuse: (why: string) => void = () => undefined;

  constructor(root: HTMLElement, studio: Studio, estimate: (sizes: number[]) => number) {
    this.root = root;
    this.studio = studio;
    this.estimate = estimate;
    this.list.className = 'pieces';
    this.time.className = 'time';
    this.slider.type = 'range';
    this.slider.min = '0';
    this.slider.max = '100';
    this.slider.value = String(Math.round((100 * Math.log(USUAL / LEAST)) / Math.log(MOST / LEAST)));
    this.slider.setAttribute('aria-label', 'Size of the photo');
    this.slider.oninput = () => {
      this.budget = Math.round(LEAST * (MOST / LEAST) ** (Number(this.slider.value) / 100));
      this.refresh();
      void this.redraw();
    };
    this.ends.append(Object.assign(document.createElement('span'), { textContent: 'Faster' }));
    this.ends.append(Object.assign(document.createElement('span'), { textContent: 'Sharper' }));
    this.check.type = 'checkbox';
    this.check.onchange = () => {
      this.original = this.check.checked;
      this.refresh();
      void this.redraw();
    };
    this.toggle.className = 'original';
    this.toggle.append(this.check, this.offer);
    this.time.append(this.headline, this.output, this.slider, this.ends);
    root.append(this.list, this.time, this.toggle);
  }

  get empty(): boolean {
    return this.pieces.length === 0;
  }

  async add(files: Iterable<File>): Promise<void> {
    for (const file of files) {
      if (file.size > LIMIT) {
        this.onrefuse(`${file.name} is ${size(file.size)}. Sound can carry up to ${size(LIMIT)}.`);
        continue;
      }
      if (file.size === 0) {
        this.onrefuse(`${file.name} is empty.`);
        continue;
      }
      const piece: Piece = { file, node: document.createElement('div') };
      piece.node.className = 'piece';
      this.pieces.push(piece);
      this.list.append(piece.node);
      this.refresh();
      const picture = file.type.startsWith('image/') && file.type !== 'image/svg+xml' && file.type !== 'image/gif';
      if (picture) piece.pixels = await read(file).catch(() => undefined);
      if (!this.pieces.includes(piece)) continue;
      if (piece.pixels) this.asPhoto(piece, piece.pixels);
      else this.asFile(piece);
      const remove = document.createElement('button');
      remove.type = 'button';
      remove.setAttribute('aria-label', `Remove ${file.name}`);
      remove.append(icon('close'));
      remove.onclick = () => {
        this.pieces = this.pieces.filter((p) => p !== piece);
        piece.node.remove();
        this.refresh();
      };
      piece.node.append(remove);
      this.refresh();
    }
  }

  private asPhoto(piece: Piece, pixels: ImageData): void {
    const canvas = document.createElement('canvas');
    canvas.setAttribute('role', 'img');
    canvas.setAttribute('aria-label', piece.file.name);
    draw(pixels, canvas);
    piece.node.append(canvas);
    piece.thumb = thumb(pixels);
    piece.developed = this.studio.develop(pixels.data, pixels.width, pixels.height, MOST);
    void piece.developed.then((data) => {
      piece.ready = data;
      this.refresh();
      return this.redraw();
    });
  }

  private asFile(piece: Piece): void {
    const { file, node } = piece;
    node.classList.add('file');
    const name = document.createElement('b');
    name.textContent = file.name;
    const detail = document.createElement('small');
    detail.textContent = [size(file.size), extension(file.name)].filter(Boolean).join(' ');
    node.append(name, detail);
    piece.sealed = this.sealFile(file);
    void piece.sealed.then((sealed) => {
      piece.length = sealed.length;
      this.refresh();
    });
  }

  private async sealFile(file: File, pixels?: ImageData): Promise<Bytes> {
    // The very first packet of a large photo already shows what it will be.
    const small = pixels && file.size > 20_000 ? await read(file, 88).catch(() => null) : null;
    const preview = small ? await this.studio.develop(small.data, small.width, small.height, 280) : NOTHING;
    const body = new Uint8Array(await file.arrayBuffer());
    return this.studio.seal({ kind: 'file', name: file.name, mime: file.type, preview, body });
  }

  /** Whether this photo goes out as the file it is. */
  private untouched(piece: Piece): boolean {
    return this.original || piece.file.size <= this.budget;
  }

  private length(piece: Piece): number {
    if (!piece.pixels) return piece.length ?? piece.file.size;
    if (this.untouched(piece)) return piece.file.size;
    return Math.min(this.budget, piece.ready?.length ?? this.budget);
  }

  /** Show how long it will take. */
  refresh(): void {
    const photos = this.pieces.filter((p) => p.pixels);
    this.root.hidden = this.empty;
    this.root.classList.toggle('single', this.pieces.length === 1 && photos.length === 1);
    if (!this.empty) {
      const sizes = this.pieces.map((p) => this.length(p) + 30);
      const total = sizes.reduce((a, b) => a + b, 0);
      const time = about(this.estimate(sizes));
      this.headline.textContent = time[0].toUpperCase() + time.slice(1);
      this.output.textContent = size(total);
      const large = photos.reduce((sum, p) => sum + p.file.size, 0);
      const adjustable = photos.length > 0 && !this.original;
      this.slider.hidden = this.ends.hidden = !adjustable;
      this.slider.setAttribute('aria-valuetext', `${size(this.budget)}, ${time}`);
      this.toggle.hidden = large <= MOST;
      this.offer.textContent = `Send ${photos.length > 1 ? 'the original files' : 'the original file'}, ${size(large)}, ${about(this.estimate(photos.map((p) => p.file.size)))}`;
    }
    this.onchange();
  }

  /** Show what the other phone will see. Always ends with the latest wish. */
  private async redraw(): Promise<void> {
    this.stale = true;
    if (this.drawing) return;
    this.drawing = true;
    while (this.stale) {
      this.stale = false;
      for (const piece of this.pieces) {
        const canvas = piece.node.querySelector('canvas');
        if (!canvas || !piece.pixels || !piece.ready) continue;
        const pixels = this.untouched(piece)
          ? piece.pixels
          : await this.studio.show(piece.ready.subarray(0, this.budget)).then((p) => p && pixelsOf(p), () => null);
        if (pixels) draw(pixels, canvas);
        if (this.stale) break;
      }
    }
    this.drawing = false;
  }

  /** Hand over everything and start with an empty tray. */
  async take(): Promise<Load[]> {
    const [pieces, budget] = [this.pieces, this.budget];
    const untouched = pieces.map((p) => this.untouched(p));
    this.pieces = [];
    this.list.replaceChildren();
    this.original = this.check.checked = false;
    this.refresh();
    const loads: Load[] = [];
    for (const [i, piece] of pieces.entries()) {
      const { file, pixels } = piece;
      const common = { name: file.name, mime: file.type, thumb: await piece.thumb?.catch(() => undefined) };
      if (pixels && !untouched[i]) {
        // It arrives as another kind of file, so without the old ending.
        const ending = extension(file.name);
        const name = (ending ? file.name.slice(0, -ending.length - 1) : file.name).slice(0, 60);
        const parcel = piece.developed!.then((data) =>
          this.studio.seal({ kind: 'picture', name, mime: '', preview: NOTHING, body: data.slice(0, budget) }),
        );
        loads.push({ ...common, kind: 'picture', name, mime: 'image/jpeg', size: budget, parcel });
      } else {
        loads.push({ ...common, kind: 'file', size: file.size, parcel: piece.sealed ?? this.sealFile(file, pixels) });
      }
    }
    return loads;
  }
}
