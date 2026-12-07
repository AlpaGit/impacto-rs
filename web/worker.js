// Worker side: runs the engine (sg0_app.wasm), which streams the game files (web pack over
// HTTP, or the files of a picked folder) and draws to the transferred OffscreenCanvas.

import init, { WebApp } from './pkg/sg0_app.js';

const loaded = init();
let app = null;
let size = null;
let pumpQueued = false;

// Called by the engine when loading results are waiting: applies them once the current
// call into the engine has returned.
function wake() {
  if (pumpQueued) return;
  pumpQueued = true;
  setTimeout(() => {
    pumpQueued = false;
    app?.pump();
  });
}

self.addEventListener('message', async ({ data }) => {
  switch (data.type) {
    case 'start':
      try {
        await loaded;
        app = await WebApp.start(
          data.canvas, data.pack ?? undefined, data.files ?? undefined,
          data.webgl, data.width, data.height, wake);
        if (size) app.resize(size.width, size.height);
        wake();
        self.postMessage({ type: 'ready', backend: app.backend() });
      } catch (error) {
        self.postMessage({ type: 'error', message: String(error?.message ?? error) });
      }
      break;
    case 'next':
      app?.next();
      break;
    case 'resize':
      // Sizes that arrive while the engine starts are applied once it is up.
      if (app) app.resize(data.width, data.height);
      else size = data;
      break;
  }
});
