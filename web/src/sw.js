// Keeps the whole app on the phone, so that it opens without any network.
// The build fills in the version and the list of files.
const VERSION = '__VERSION__';
const FILES = ['__FILES__'];
const CACHE = `sedov-${VERSION}`;
const INBOX = 'sedov-shared';

self.addEventListener('install', (event) => {
  event.waitUntil(
    caches
      .open(CACHE)
      .then((cache) => cache.addAll(FILES.map((file) => new Request(file, { cache: 'reload' }))))
      .then(() => self.skipWaiting()),
  );
});

self.addEventListener('activate', (event) => {
  event.waitUntil(
    caches
      .keys()
      .then((names) => names.filter((n) => n.startsWith('sedov-') && n !== CACHE && n !== INBOX))
      .then((old) => Promise.all(old.map((n) => caches.delete(n))))
      .then(() => self.clients.claim()),
  );
});

self.addEventListener('fetch', (event) => {
  const { request } = event;
  const url = new URL(request.url);
  if (url.origin !== location.origin) return;

  // Something shared to Sedov from another app arrives as a form.
  if (request.method === 'POST' && url.searchParams.has('share')) {
    event.respondWith(receiveShare(request));
    return;
  }
  if (request.method !== 'GET') return;
  event.respondWith(
    caches.open(CACHE).then(async (cache) => {
      // Some servers say that files vary by who asks. These do not.
      const hit = await cache.match(request, { ignoreSearch: true, ignoreVary: true });
      if (hit) return hit;
      try {
        return await fetch(request);
      } catch (error) {
        const app = request.mode === 'navigate' && (await cache.match('./'));
        if (app) return app;
        throw error;
      }
    }),
  );
});

async function receiveShare(request) {
  const form = await request.formData();
  const cache = await caches.open(INBOX);
  const text = ['title', 'text', 'url'].map((k) => form.get(k)).filter(Boolean).join('\n');
  if (text) await cache.put('shared/text', new Response(text));
  let i = 0;
  for (const file of form.getAll('files')) {
    const headers = { 'content-type': file.type || 'application/octet-stream', 'x-name': encodeURIComponent(file.name) };
    await cache.put(`shared/file-${i++}`, new Response(file, { headers }));
  }
  return Response.redirect('./?shared', 303);
}
