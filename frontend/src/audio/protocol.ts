/** WS /ws/audio ikili çerçevesi: 16 baytlık "MRAD" başlığı + PCM_S16LE stereo. */
export const HEADER_BYTES = 16;
export const SAMPLE_RATE = 48000;

export interface AudioFrame {
  seq: number;
  left: Float32Array<ArrayBuffer>;
  right: Float32Array<ArrayBuffer>;
}

export function parseFrame(buffer: ArrayBuffer): AudioFrame | null {
  if (buffer.byteLength < HEADER_BYTES + 4) return null;
  const view = new DataView(buffer);
  if (view.getUint32(0, false) !== 0x4d524144) return null; // "MRAD"
  if (view.getUint8(4) !== 1 || view.getUint8(5) !== 0) return null;
  if (view.getUint32(12, true) !== SAMPLE_RATE) return null;
  const payload = buffer.byteLength - HEADER_BYTES;
  if (payload % 4 !== 0) return null;

  const frames = payload / 4;
  const left = new Float32Array(frames);
  const right = new Float32Array(frames);
  // Desteklenen tüm hedefler little-endian; 16 baytlık ofset i16 hizalıdır.
  const pcm = new Int16Array(buffer, HEADER_BYTES, frames * 2);
  for (let i = 0; i < frames; i++) {
    left[i] = pcm[i * 2]! / 32768;
    right[i] = pcm[i * 2 + 1]! / 32768;
  }
  return { seq: view.getUint32(8, true), left, right };
}
