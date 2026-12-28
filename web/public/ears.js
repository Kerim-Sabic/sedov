// Runs on the audio thread: hands what the microphone hears to the worker, in
// pieces of about 20 ms.
class Ears extends AudioWorkletProcessor {
  constructor() {
    super();
    this.size = Math.ceil((sampleRate * 0.02) / 128) * 128;
    this.chunk = new Float32Array(this.size);
    this.filled = 0;
    this.out = null;
    this.port.onmessage = (e) => {
      this.out = e.data;
    };
  }

  process(inputs) {
    const input = inputs[0];
    if (!input || input.length === 0) return true;
    // Some phones deliver two microphones as stereo. Take the first.
    this.chunk.set(input[0], this.filled);
    this.filled += input[0].length;
    if (this.filled >= this.size) {
      this.out?.postMessage(this.chunk, [this.chunk.buffer]);
      this.chunk = new Float32Array(this.size);
      this.filled = 0;
    }
    return true;
  }
}
registerProcessor('ears', Ears);
