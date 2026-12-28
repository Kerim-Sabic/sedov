/** Photos on their way into and out of the format that is sent. */
import type { Picture } from './core.ts';

/** Longest side of a photo that is sent. */
const SIDE = 1280;

/** An image file as pixels, no larger than needed. Fails if it is not one. */
export async function read(file: Blob, side = SIDE): Promise<ImageData> {
  const bitmap = await createImageBitmap(file);
  const shrink = Math.min(1, side / Math.max(bitmap.width, bitmap.height));
  const [width, height] = [bitmap.width, bitmap.height].map((n) => Math.max(1, Math.round(n * shrink)));
  let [source, w, h]: [CanvasImageSource, number, number] = [bitmap, bitmap.width, bitmap.height];
  // In halves: some browsers skip pixels when shrinking by more at once.
  while (w > 2 * width) {
    const [half, c] = canvas(Math.round(w / 2), Math.round(h / 2));
    c.drawImage(source, 0, 0, half.width, half.height);
    [source, w, h] = [half, half.width, half.height];
  }
  const [last, c] = canvas(width, height);
  // There is no transparency on the way.
  c.fillStyle = '#fff';
  c.fillRect(0, 0, width, height);
  c.drawImage(source, 0, 0, width, height);
  bitmap.close();
  const pixels = c.getImageData(0, 0, width, height);
  last.width = 0;
  return pixels;
}

function canvas(width: number, height: number): [HTMLCanvasElement, CanvasRenderingContext2D] {
  const el = document.createElement('canvas');
  el.width = width;
  el.height = height;
  const c = el.getContext('2d', { willReadFrequently: true })!;
  c.imageSmoothingQuality = 'high';
  return [el, c];
}

/** Workers of some browsers cannot make these themselves. */
export const pixelsOf = (p: Picture): ImageData => new ImageData(p.rgba, p.width, p.height);

export function draw(pixels: ImageData, on: HTMLCanvasElement): void {
  if (on.width !== pixels.width) on.width = pixels.width;
  if (on.height !== pixels.height) on.height = pixels.height;
  on.getContext('2d')!.putImageData(pixels, 0, 0);
}

/** An ordinary image file that any app can open. */
export function toFile(pixels: ImageData, quality = 0.94): Promise<Blob> {
  const [el, c] = canvas(pixels.width, pixels.height);
  c.putImageData(pixels, 0, 0);
  return new Promise((resolve, reject) => {
    el.toBlob((b) => (b ? resolve(b) : reject(new Error('This browser cannot save pictures'))), 'image/jpeg', quality);
  });
}

/** A small square version for the list. */
export async function thumb(source: ImageData | Blob): Promise<Blob> {
  const pixels = source instanceof ImageData ? source : await read(source, 400);
  const [from, c] = canvas(pixels.width, pixels.height);
  c.putImageData(pixels, 0, 0);
  const side = Math.min(pixels.width, pixels.height);
  const [to, d] = canvas(168, 168);
  d.drawImage(from, (pixels.width - side) / 2, (pixels.height - side) / 2, side, side, 0, 0, 168, 168);
  return new Promise((resolve, reject) => {
    to.toBlob((b) => (b ? resolve(b) : reject(new Error('This browser cannot save pictures'))), 'image/jpeg', 0.85);
  });
}
