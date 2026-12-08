// Worker side: runs the engine (sg0_app.wasm), which streams the game files (web pack over
// HTTP, or the files of a picked folder), runs the game's frames at 60 per second and draws
// to the transferred OffscreenCanvas when they change it.

import init, { WebApp } from './pkg/sg0_app.js';

const loaded = init();
let app = null;
let size = null;
let pumpQueued = false;
let running = false;
// The page found the pack's movies before the engine was up.
let movies = false;

// Tells the page once that the startup files are in and the game runs (or has stopped on a
// message, which it draws itself). Until then the engine draws the loading progress.
function report() {
  if (running || app.loading()) return;
  running = true;
  self.postMessage({ type: 'running' });
}

// Called by the engine when loading results are waiting: applies them once the current
// call into the engine has returned.
function wake() {
  if (pumpQueued) return;
  pumpQueued = true;
  setTimeout(() => {
    pumpQueued = false;
    if (!app) return;
    app.pump();
    report();
  });
}

// The game's clock: frames of 1/60 s, counted from real time. requestAnimationFrame stops
// while the page is hidden, and so does the game, as the original does in the background.
const nextFrame = self.requestAnimationFrame
  ? (step) => self.requestAnimationFrame(step)
  : (step) => setTimeout(() => step(performance.now()), 1000 / 60);
let last = null;
let owed = 0;
function step(now) {
  if (last !== null) owed += ((now - last) * 60) / 1000;
  last = now;
  const frames = Math.floor(owed);
  owed -= frames;
  if (frames > 0) {
    app.tick(frames);
    report();
    let request;
    while ((request = app.takeRequest())) {
      self.postMessage({ type: 'host', request });
    }
    const movie = app.takeMovie();
    if (movie) self.postMessage({ type: 'movie', ...movie });
  }
  nextFrame(step);
}

self.addEventListener('message', async ({ data }) => {
  switch (data.type) {
    case 'start':
      try {
        await loaded;
        const seed = (Math.random() * 0x100000000) >>> 0;
        app = await WebApp.start(
          data.canvas, data.pack ?? undefined, data.files ?? undefined,
          data.webgl, data.width, data.height, wake, seed,
          data.lang ?? undefined, data.voice ?? undefined);
        if (size) app.resize(size.width, size.height);
        if (movies) app.setMoviePlayer(true);
        wake();
        nextFrame(step);
        self.postMessage({ type: 'ready', backend: app.backend() });
      } catch (error) {
        self.postMessage({ type: 'error', message: String(error?.message ?? error) });
      }
      break;
    case 'key':
      app?.key(data.code, data.down);
      break;
    case 'movies':
      if (app) app.setMoviePlayer(true);
      else movies = true;
      break;
    case 'movieFrame':
      // The GPU has copied the frame when the call returns: its memory can go.
      app?.movieFrame(data.serial, data.frame, data.time);
      data.frame.close();
      break;
    case 'movieEnded':
      app?.movieEnded(data.failed);
      break;
    case 'point':
      app?.point(data.x, data.y);
      break;
    case 'touch':
      app?.touch(data.id, data.phase, data.x, data.y);
      break;
    case 'leave':
      app?.leave();
      break;
    case 'button':
      app?.button(data.button, data.down);
      break;
    case 'wheel':
      app?.wheel(data.notches);
      break;
    case 'blur':
      app?.releaseAll();
      break;
    case 'fullscreen':
      app?.setFullScreen(data.on);
      break;
    case 'audio':
      // The page's AudioWorklet asks for sound through this port; silence until the engine
      // runs, so that its count of frames asked for stays right.
      data.port.onmessage = ({ data: { need } }) => {
        if (!need) return;
        const block = app ? app.renderAudio(need) : new Float32Array(2 * need);
        data.port.postMessage(block, [block.buffer]);
      };
      break;
    case 'resize':
      // Sizes that arrive while the engine starts are applied once it is up.
      if (app) app.resize(data.width, data.height);
      else size = data;
      break;
  }
});
