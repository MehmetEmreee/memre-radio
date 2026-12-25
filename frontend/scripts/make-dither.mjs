/**
 * Bant kırıcı mavi gürültü karosunu (src/design/dither.png) üretir: `node scripts/make-dither.mjs`.
 * Void-and-cluster (Ulichney 1993), 128×128, kenarları sarmalı, tohumu sabit. Çıktı beyaz ve
 * 0–4/255 alfadır; koyu geçişlerin üstünde 8 bitlik basamak kenarlarını görünmez dokuya çevirir.
 */
import fs from 'node:fs';
import path from 'node:path';
import zlib from 'node:zlib';

const N = 128;
const LEVELS = 5;
const SIGMA = 1.9;
const total = N * N;

let seed = 20261225;
const random = () => {
  seed = (seed * 48271) % 2147483647;
  return seed / 2147483647;
};

const kernel = new Float64Array(total);
for (let y = 0; y < N; y++)
  for (let x = 0; x < N; x++) {
    const dx = Math.min(x, N - x);
    const dy = Math.min(y, N - y);
    kernel[y * N + x] = Math.exp(-(dx * dx + dy * dy) / (2 * SIGMA * SIGMA));
  }

const bits = new Uint8Array(total);
const energy = new Float64Array(total);
const toggle = (index, on) => {
  bits[index] = on ? 1 : 0;
  const px = index % N;
  const py = (index / N) | 0;
  const sign = on ? 1 : -1;
  for (let y = 0; y < N; y++) {
    const row = ((y - py + N) % N) * N;
    for (let x = 0; x < N; x++) energy[y * N + x] += sign * kernel[row + ((x - px + N) % N)];
  }
};
/** Dolu noktaların en sıkışığı (value=1, sign=1) ya da boşların en tenhası (value=0, sign=-1). */
const extreme = (value, sign) => {
  let best = -1;
  let score = -Infinity;
  for (let i = 0; i < total; i++)
    if (bits[i] === value && sign * energy[i] > score) {
      score = sign * energy[i];
      best = i;
    }
  return best;
};

const initial = Math.floor(total / 10);
for (let placed = 0; placed < initial; ) {
  const i = Math.floor(random() * total);
  if (bits[i]) continue;
  toggle(i, true);
  placed++;
}
for (let guard = 0; guard < total; guard++) {
  const cluster = extreme(1, 1);
  toggle(cluster, false);
  const hole = extreme(0, -1);
  toggle(hole, true);
  if (hole === cluster) break;
}

const rank = new Uint16Array(total);
const startBits = bits.slice();
const startEnergy = energy.slice();
for (let r = initial - 1; r >= 0; r--) {
  const i = extreme(1, 1);
  toggle(i, false);
  rank[i] = r;
}
bits.set(startBits);
energy.set(startEnergy);
for (let r = initial; r < total; r++) {
  const i = extreme(0, -1);
  toggle(i, true);
  rank[i] = r;
}

const crc32 = (buffer) => {
  let c = 0xffffffff;
  for (const byte of buffer) {
    c ^= byte;
    for (let k = 0; k < 8; k++) c = (c >>> 1) ^ (0xedb88320 & -(c & 1));
  }
  return (c ^ 0xffffffff) >>> 0;
};
const chunk = (type, data) => {
  const body = Buffer.concat([Buffer.from(type, 'ascii'), data]);
  const out = Buffer.alloc(body.length + 8);
  out.writeUInt32BE(data.length, 0);
  body.copy(out, 4);
  out.writeUInt32BE(crc32(body), body.length + 4);
  return out;
};

const stride = N * 2 + 1;
const raw = Buffer.alloc(N * stride);
for (let y = 0; y < N; y++)
  for (let x = 0; x < N; x++) {
    raw[y * stride + 1 + x * 2] = 255;
    raw[y * stride + 2 + x * 2] = Math.floor((rank[y * N + x] * LEVELS) / total);
  }
const header = Buffer.alloc(13);
header.writeUInt32BE(N, 0);
header.writeUInt32BE(N, 4);
header[8] = 8;
header[9] = 4; // gri + alfa
const file = path.resolve(import.meta.dirname, '../src/design/dither.png');
fs.writeFileSync(
  file,
  Buffer.concat([
    Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]),
    chunk('IHDR', header),
    chunk('IDAT', zlib.deflateSync(raw, { level: 9 })),
    chunk('IEND', Buffer.alloc(0)),
  ]),
);
console.log(`dither.png: ${fs.statSync(file).size} bayt`);
