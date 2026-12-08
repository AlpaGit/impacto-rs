// Page side: chooses where the game files come from, hands the canvas to the engine's
// worker, and forwards input and size changes. Nothing heavy runs here.
//
// Parameters of the page address:
//   ?pack=<url>   base address of the web pack (default: ./pack/ on this server)
//   ?lang=<code>  language overlay code (default: saved choice or pack default)
//   ?voice=<code> voice language overlay code (default: saved choice or pack default)
//   ?folder       read a USRDIR folder picked on this computer instead
//   ?webgl        skip WebGPU

const LANG_KEY = 'sg0-lang';
const VOICE_KEY = 'sg0-voice';
const params = new URLSearchParams(location.search);
const canvas = document.getElementById('screen');
const picker = document.getElementById('usrdir');
const status = document.getElementById('status');
const worker = new Worker(new URL('./worker.js', import.meta.url), { type: 'module' });
const webgl = params.has('webgl');
let started = false;

function preferredLanguage() {
  const fromUrl = params.get('lang')?.trim().toLowerCase();
  if (fromUrl) return fromUrl;
  try {
    return localStorage.getItem(LANG_KEY) || undefined;
  } catch {
    return undefined;
  }
}

function preferredVoiceLanguage() {
  const fromUrl = params.get('voice')?.trim().toLowerCase();
  if (fromUrl) return fromUrl;
  try {
    return localStorage.getItem(VOICE_KEY) || undefined;
  } catch {
    return undefined;
  }
}

function pixelSize() {
  const box = canvas.getBoundingClientRect();
  return {
    width: Math.max(1, Math.round(box.width * devicePixelRatio)),
    height: Math.max(1, Math.round(box.height * devicePixelRatio)),
  };
}

function start(source) {
  const offscreen = canvas.transferControlToOffscreen();
  const lang = preferredLanguage();
  const voice = preferredVoiceLanguage();
  worker.postMessage({ type: 'start', canvas: offscreen, webgl, lang, voice, ...source, ...pixelSize() }, [offscreen]);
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
  serviceWorker(pack).then(() => {
    start({ pack });
    loadMovies(pack);
  });
}

// Movies: the pack's `movie` archive (WEBPACK.md), played by a <video> kept out of sight.
// Each frame it shows goes to the engine, which draws it among the scene's layers; the video
// plays the sound itself, at the game's movie volume. Without the archive (a picked folder
// holds Bink files) the engine ends each movie as it starts.
let movieUrls = null;
async function loadMovies(pack) {
  try {
    const manifestResp = await fetch(new URL('manifest.txt', pack), { cache: 'no-cache' });
    if (!manifestResp.ok) return;
    const manifest = await manifestResp.text();
    const entry = manifest.split('\n').find((line) => line.startsWith('movie '));
    if (!entry) return;
    const indexUrl = new URL(entry.slice('movie '.length).trim(), pack);
    const indexResp = await fetch(indexUrl);
    if (!indexResp.ok) return;
    const index = await indexResp.text();
    // After its header line: id, size, format, file, original name, tab separated.
    const urls = new Map();
    for (const row of index.split('\n').slice(1)) {
      const [id, , , file] = row.split('\t');
      if (file) urls.set(Number(id), new URL(file, indexUrl).href);
    }
    movieUrls = urls;
    worker.postMessage({ type: 'movies' });
  } catch (error) {
    console.warn('no movies:', error);
  }
}

const video = document.createElement('video');
video.crossOrigin = 'anonymous';
video.playsInline = true;
video.setAttribute('playsinline', '');
video.preload = 'auto';
// Keep the <video> attached in the DOM (1x1 near-transparent behind the canvas) so mobile
// Chrome and Safari do not throttle or reject playback of a detached element.
video.style.cssText = 'position:fixed;top:0;left:0;width:1px;height:1px;opacity:0.001;pointer-events:none;z-index:-1;';
document.body.appendChild(video);
let moviePlaying = false;
let videoUnlocked = false;
// The engine's number for the movie playing, which its frames carry back.
let movieSerial = 0;
let movieFrameHandle = null;
let lastMovieTime = -1;

function movieEnded(failed) {
  if (moviePlaying) worker.postMessage({ type: 'movieEnded', failed });
}

function sendMovieFrame(time) {
  if (!moviePlaying || video.readyState < 2 || video.videoWidth === 0) return;
  // A VideoFrame goes to the GPU without a copy; browsers without it get an ImageBitmap.
  if (typeof VideoFrame === 'function') {
    const frame = new VideoFrame(video, { timestamp: Math.round(time * 1e6) });
    worker.postMessage({ type: 'movieFrame', serial: movieSerial, frame, time }, [frame]);
  } else {
    const serial = movieSerial;
    createImageBitmap(video).then((frame) => {
      worker.postMessage({ type: 'movieFrame', serial, frame, time }, [frame]);
    });
  }
}

// One call per frame the video presents, with its time in the movie.
function watchMovieFrames(serial) {
  if (!moviePlaying || serial !== movieSerial) return;
  if ('requestVideoFrameCallback' in video) {
    movieFrameHandle = video.requestVideoFrameCallback((now, meta) => {
      movieFrameHandle = null;
      if (!moviePlaying || serial !== movieSerial) return;
      sendMovieFrame(meta.mediaTime);
      watchMovieFrames(serial);
    });
  } else {
    movieFrameHandle = requestAnimationFrame(() => {
      movieFrameHandle = null;
      if (!moviePlaying || serial !== movieSerial) return;
      if (video.currentTime !== lastMovieTime && video.readyState >= 2) {
        lastMovieTime = video.currentTime;
        sendMovieFrame(lastMovieTime);
      }
      watchMovieFrames(serial);
    });
  }
}

function playMovie({ play, loop, gain, serial }) {
  stopMovie();
  const url = movieUrls?.get(play);
  movieSerial = serial;
  moviePlaying = true;
  lastMovieTime = -1;
  if (!url) {
    movieEnded(true);
    moviePlaying = false;
    return;
  }
  video.muted = false;
  video.src = url;
  video.loop = loop;
  video.volume = Math.min(1, gain);
  video.play().catch((error) => {
    // Before the player's first gesture, browsers allow muted playback only: play muted and
    // unmute on the first click or key (in startAudio).
    if (error?.name === 'NotAllowedError' && !video.muted) {
      video.muted = true;
      return video.play();
    }
    throw error;
  }).catch((error) => {
    console.warn('movie:', error);
    movieEnded(true);
    stopMovie();
  });
  watchMovieFrames(serial);
}

function stopMovie() {
  if (!moviePlaying) return;
  moviePlaying = false;
  if (movieFrameHandle !== null) {
    if ('cancelVideoFrameCallback' in video) video.cancelVideoFrameCallback(movieFrameHandle);
    else cancelAnimationFrame(movieFrameHandle);
    movieFrameHandle = null;
  }
  video.pause();
  video.removeAttribute('src');
  video.load();
}

video.addEventListener('ended', () => {
  if (!moviePlaying) return;
  movieEnded(false);
});
video.addEventListener('error', () => {
  if (!moviePlaying) return;
  movieEnded(true);
  stopMovie();
});
// The game stops while the page is hidden; so does its movie.
document.addEventListener('visibilitychange', () => {
  if (!moviePlaying) return;
  if (document.hidden) video.pause();
  else video.play().catch((error) => console.warn('movie:', error));
});

// Browsers start audio only after a gesture: the first click or key opens the AudioContext
// and its worklet, which then pulls the game's sound from the worker.
let audio = null;
function startAudio() {
  if (moviePlaying) {
    if (video.muted) video.muted = false;
    if (video.paused) video.play().catch(() => {});
  } else if (!videoUnlocked) {
    videoUnlocked = true;
    // Touch/click gesture blesses the <video> element on mobile browsers before the first movie.
    const p = video.play();
    if (p) p.then(() => { if (!moviePlaying) video.pause(); }, () => {});
  }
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

// The pointer in device pixels of the canvas, as the engine draws in.
function canvasPos(event) {
  const box = canvas.getBoundingClientRect();
  return {
    x: (event.clientX - box.left) * devicePixelRatio,
    y: (event.clientY - box.top) * devicePixelRatio,
  };
}
function point(event) {
  const { x, y } = canvasPos(event);
  worker.postMessage({ type: 'point', x, y });
}
function sendTouch(event, phase) {
  event.preventDefault();
  const { x, y } = canvasPos(event);
  worker.postMessage({ type: 'touch', id: event.pointerId, phase, x, y });
}
canvas.addEventListener('pointerdown', (event) => {
  startAudio();
  if (event.pointerType === 'touch') {
    try { canvas.setPointerCapture(event.pointerId); } catch {}
    sendTouch(event, 0);
    return;
  }
  point(event);
  worker.postMessage({ type: 'button', button: event.button, down: true });
});
canvas.addEventListener('pointerup', (event) => {
  if (event.pointerType === 'touch') {
    sendTouch(event, 2);
    return;
  }
  point(event);
  worker.postMessage({ type: 'button', button: event.button, down: false });
});
canvas.addEventListener('pointermove', (event) => {
  if (event.pointerType === 'touch') {
    sendTouch(event, 1);
    return;
  }
  point(event);
});
canvas.addEventListener('pointerleave', (event) => {
  if (event.pointerType === 'touch') return;
  worker.postMessage({ type: 'leave' });
});
canvas.addEventListener('pointercancel', (event) => {
  if (event.pointerType === 'touch') {
    sendTouch(event, 3);
    return;
  }
  worker.postMessage({ type: 'button', button: event.button, down: false });
  worker.postMessage({ type: 'leave' });
});
// The right button belongs to the game (it cancels, as the pad's B).
canvas.addEventListener('contextmenu', (event) => event.preventDefault());
canvas.addEventListener('wheel', (event) => {
  event.preventDefault();
  // A notch is about 100 pixels in browsers; up is away from the player.
  const notches = event.deltaMode === WheelEvent.DOM_DELTA_PIXEL
    ? Math.round(-event.deltaY / 100) : Math.round(-event.deltaY);
  if (notches) worker.postMessage({ type: 'wheel', notches });
}, { passive: false });
// The keys that would scroll the page or go back.
const PAGE_KEYS = new Set(['Space', 'ArrowUp', 'ArrowDown', 'ArrowLeft', 'ArrowRight', 'Backspace']);
function key(event, down) {
  if (PAGE_KEYS.has(event.code)) event.preventDefault();
  if (event.repeat) return;
  worker.postMessage({ type: 'key', code: event.code, down });
}
addEventListener('keydown', (event) => {
  startAudio();
  key(event, true);
});
addEventListener('keyup', (event) => key(event, false));
addEventListener('blur', () => worker.postMessage({ type: 'blur' }));
document.addEventListener('fullscreenchange', () => {
  worker.postMessage({ type: 'fullscreen', on: Boolean(document.fullscreenElement) });
});
new ResizeObserver(() => {
  if (started) worker.postMessage({ type: 'resize', ...pixelSize() });
}).observe(canvas);

worker.addEventListener('message', ({ data }) => {
  if (data.type === 'movie') {
    if (data.stop) stopMovie();
    else playMovie(data);
    return;
  }
  // What the game asks of the page: to quit, or to swap full screen and window.
  if (data.type === 'host') {
    if (data.request === 'exit') {
      worker.terminate();
      document.body.dataset.state = 'exited';
      status.textContent = 'Partie quittée. Rechargez la page pour rejouer.';
    } else if (data.request.startsWith('lang:')) {
      const code = data.request.slice('lang:'.length);
      try { localStorage.setItem(LANG_KEY, code); } catch {}
    } else if (data.request.startsWith('voice:')) {
      const code = data.request.slice('voice:'.length);
      try { localStorage.setItem(VOICE_KEY, code); } catch {}
    } else if (data.request.startsWith('fullscreen')) {
      const on = data.request === 'fullscreen' ? !document.fullscreenElement
        : data.request === 'fullscreen-on';
      if (on !== Boolean(document.fullscreenElement)) {
        const done = on ? document.documentElement.requestFullscreen() : document.exitFullscreen();
        done.catch((error) => console.warn('full screen:', error));
      }
    }
    return;
  }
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
