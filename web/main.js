// Page side: picks the folder, hands the canvas and the files to the engine's worker, and
// forwards input and size changes. Nothing heavy runs here.

const canvas = document.getElementById('screen');
const picker = document.getElementById('usrdir');
const status = document.getElementById('status');
const worker = new Worker(new URL('./worker.js', import.meta.url), { type: 'module' });
let started = false;

function pixelSize() {
  const box = canvas.getBoundingClientRect();
  return {
    width: Math.max(1, Math.round(box.width * devicePixelRatio)),
    height: Math.max(1, Math.round(box.height * devicePixelRatio)),
  };
}

picker.addEventListener('change', () => {
  if (started || picker.files.length === 0) return;
  // File objects are references to the user's files: posting them copies no data.
  const bg = Array.from(picker.files).find((file) => file.name.toLowerCase() === 'bg.mpk');
  const offscreen = canvas.transferControlToOffscreen();
  const webgl = new URLSearchParams(location.search).has('webgl');
  worker.postMessage({ type: 'start', canvas: offscreen, bg, webgl, ...pixelSize() }, [offscreen]);
  started = true;
  picker.disabled = true;
  status.textContent = 'Chargement…';
});

canvas.addEventListener('pointerdown', () => worker.postMessage({ type: 'next' }));
addEventListener('keydown', (event) => {
  if ([' ', 'Enter', 'ArrowRight'].includes(event.key)) worker.postMessage({ type: 'next' });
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
