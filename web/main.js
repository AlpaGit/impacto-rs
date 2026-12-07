// Page side: chooses where the game files come from, hands the canvas to the engine's
// worker, and forwards input and size changes. Nothing heavy runs here.
//
// Parameters of the page address:
//   ?pack=<url>  base address of the web pack (default: ./pack/ on this server)
//   ?folder      read a USRDIR folder picked on this computer instead
//   ?webgl       skip WebGPU

const params = new URLSearchParams(location.search);
const canvas = document.getElementById('screen');
const picker = document.getElementById('usrdir');
const status = document.getElementById('status');
const worker = new Worker(new URL('./worker.js', import.meta.url), { type: 'module' });
const webgl = params.has('webgl');
let started = false;

function pixelSize() {
  const box = canvas.getBoundingClientRect();
  return {
    width: Math.max(1, Math.round(box.width * devicePixelRatio)),
    height: Math.max(1, Math.round(box.height * devicePixelRatio)),
  };
}

function start(source) {
  const offscreen = canvas.transferControlToOffscreen();
  worker.postMessage({ type: 'start', canvas: offscreen, webgl, ...source, ...pixelSize() }, [offscreen]);
  started = true;
  // Until the engine is up; then it draws the loading progress itself.
  status.textContent = 'Chargement…';
}

// The service worker caches the pack (only the pack) for offline play. Pack requests made
// before it controls the page would bypass it, so wait for it a little; without it (no
// secure context, private mode...) the game still streams, just without the offline copy.
async function serviceWorker(pack) {
  if (!('serviceWorker' in navigator)) return;
  try {
    await navigator.serviceWorker.register(`sw.js?pack=${encodeURIComponent(pack)}`);
    if (navigator.serviceWorker.controller) return;
    await new Promise((resolve) => {
      navigator.serviceWorker.addEventListener('controllerchange', resolve, { once: true });
      setTimeout(resolve, 3000);
    });
  } catch (error) {
    console.warn('service worker unavailable, no offline cache:', error);
  }
}

if (params.has('folder')) {
  document.body.dataset.mode = 'folder';
  picker.addEventListener('change', () => {
    if (started || picker.files.length === 0) return;
    // File objects are references to the user's files: posting them copies no data, and
    // nothing is sent anywhere.
    const files = Array.from(picker.files).filter((file) => file.name.toLowerCase().endsWith('.mpk'));
    picker.disabled = true;
    start({ files });
  });
} else {
  const pack = new URL(params.get('pack') ?? 'pack/', location.href).href;
  serviceWorker(pack).then(() => start({ pack }));
}

// Browsers start audio only after a gesture: the first click or key opens the AudioContext
// and its worklet, which then pulls the game's sound from the worker.
let audio = null;
function startAudio() {
  if (audio) return;
  try {
    // The rate the engine mixes at (AUDIO_RATE in platform/web.rs).
    audio = new AudioContext({ sampleRate: 48000, latencyHint: 'interactive' });
  } catch (error) {
    console.warn('no sound:', error);
    audio = 'failed';
    return;
  }
  audio.audioWorklet.addModule('sg0-audio-worklet.js').then(() => {
    const node = new AudioWorkletNode(audio, 'sg0-audio', {
      numberOfInputs: 0,
      outputChannelCount: [2],
      processorOptions: { bufferFrames: 4096 },
    });
    node.connect(audio.destination);
    const { port1, port2 } = new MessageChannel();
    node.port.postMessage(port1, [port1]);
    worker.postMessage({ type: 'audio', port: port2 }, [port2]);
  }).catch((error) => console.warn('no sound:', error));
}

canvas.addEventListener('pointerdown', (event) => {
  startAudio();
  // Device pixels of the canvas, as the engine draws in.
  const box = canvas.getBoundingClientRect();
  const x = (event.clientX - box.left) * devicePixelRatio;
  const y = (event.clientY - box.top) * devicePixelRatio;
  worker.postMessage({ type: 'click', x, y });
});
addEventListener('keydown', (event) => {
  if (event.repeat) return;
  startAudio();
  if (event.key === ' ' || event.key === 'Enter') worker.postMessage({ type: 'advance' });
  else if (event.key === 'ArrowUp') worker.postMessage({ type: 'select', down: false });
  else if (event.key === 'ArrowDown') worker.postMessage({ type: 'select', down: true });
});
new ResizeObserver(() => {
  if (started) worker.postMessage({ type: 'resize', ...pixelSize() });
}).observe(canvas);

worker.addEventListener('message', ({ data }) => {
  document.body.dataset.state = data.type;
  if (data.type === 'ready') {
    document.title = `STEINS;GATE 0 (${data.backend})`;
    status.textContent = '';
  } else if (data.type === 'error') {
    status.textContent = `Impossible de démarrer : ${data.message}`;
  }
});
worker.addEventListener('error', (event) => {
  document.body.dataset.state = 'error';
  status.textContent = `Erreur du moteur : ${event.message}`;
});
