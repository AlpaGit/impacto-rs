// Worker side: runs the engine (sg0_app.wasm), which reads the game files with
// FileReaderSync and draws to the transferred OffscreenCanvas.

import init, { WebApp } from './pkg/sg0_app.js';

const loaded = init();
let app = null;
let size = null;

self.addEventListener('message', async ({ data }) => {
  switch (data.type) {
    case 'start':
      try {
        await loaded;
        app = await WebApp.start(data.canvas, data.bg, data.webgl, data.width, data.height);
        if (size) app.resize(size.width, size.height);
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
