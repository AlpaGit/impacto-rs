// Plays the stereo blocks the game's worker renders with sg0_audio::Mixer.
//
// The game runs in a Web Worker, WebAudio on the page: the page creates this node on the
// first click or key press (browsers only start audio after a gesture), then hands one end
// of a MessageChannel to this processor and the other to the worker, which talk directly:
//   worklet -> worker: { need: frames }    whenever the queue drops below `bufferFrames`
//   worker -> worklet: Float32Array        interleaved stereo frames, transferred
// The worklet pulls, so the worker renders at the device's pace and the clocks never drift.
// When the worker is late (a long load), the gap plays as silence.

class Sg0Audio extends AudioWorkletProcessor {
  constructor(options) {
    super();
    this.blocks = [];
    this.offset = 0; // frames of blocks[0] already played
    this.queued = 0; // frames in blocks, not yet played
    this.asked = 0; // frames requested, not yet received
    this.target = options.processorOptions?.bufferFrames ?? 4096;
    this.worker = null;
    this.port.onmessage = ({ data }) => {
      if (!(data instanceof MessagePort)) return;
      this.worker = data;
      this.worker.onmessage = ({ data: block }) => {
        const frames = block.length >> 1;
        this.asked = Math.max(0, this.asked - frames);
        if (frames === 0) return;
        this.blocks.push(block);
        this.queued += frames;
      };
      this.ask();
    };
  }

  ask() {
    const missing = this.target - this.queued - this.asked;
    // Ask in chunks of at least 512 frames: fewer messages, same latency.
    if (this.worker && missing >= 512) {
      this.asked += missing;
      this.worker.postMessage({ need: missing });
    }
  }

  process(_inputs, outputs) {
    const [left, right] = outputs[0];
    let i = 0;
    while (i < left.length && this.blocks.length > 0) {
      const block = this.blocks[0];
      const frames = block.length >> 1;
      const n = Math.min(left.length - i, frames - this.offset);
      for (let k = 0; k < n; k++) {
        const s = 2 * (this.offset + k);
        left[i + k] = block[s];
        if (right) right[i + k] = block[s + 1];
      }
      i += n;
      this.offset += n;
      this.queued -= n;
      if (this.offset === frames) {
        this.blocks.shift();
        this.offset = 0;
      }
    }
    left.fill(0, i);
    if (right) right.fill(0, i);
    this.ask();
    return true;
  }
}

registerProcessor('sg0-audio', Sg0Audio);
