// Service worker: keeps the game pack available offline, and never touches the app's own
// code (index.html, .js, .wasm), which always comes from the network so that a new build
// shows up on reload.
//
// Pack files have content-derived names and never change: cache first. The manifest is the
// one file that changes: network first, the cached copy when offline.

const CACHE = 'sg0-pack-v1';
const PACK = new URL(new URL(location.href).searchParams.get('pack') ?? './pack/', location.href).href;

self.addEventListener('install', () => self.skipWaiting());
self.addEventListener('activate', (event) => event.waitUntil(self.clients.claim()));

self.addEventListener('fetch', (event) => {
  const request = event.request;
  if (request.method !== 'GET' || !request.url.startsWith(PACK)) return;
  // Movies stream in ranges, which the cache cannot hold: straight to the network.
  if (request.headers.has('range')) return;
  event.respondWith(request.url.endsWith('/manifest.txt')
    ? networkFirst(event, request)
    : cacheFirst(event, request));
});

async function cacheFirst(event, request) {
  const cache = await caches.open(CACHE);
  const hit = await cache.match(request);
  if (hit) return hit;
  const response = await fetch(request);
  if (response.ok) event.waitUntil(cache.put(request, response.clone()));
  return response;
}

async function networkFirst(event, request) {
  const cache = await caches.open(CACHE);
  try {
    const response = await fetch(request);
    if (response.ok) event.waitUntil(cache.put(request, response.clone()));
    return response;
  } catch (error) {
    const hit = await cache.match(request);
    if (hit) return hit;
    throw error;
  }
}
