/** Etkin istasyon yokken sahnenin kullandığı renkler. */
export const DEFAULT_A = '#0c4a6e';
export const DEFAULT_B = '#38b6ff';

const STOPS = 11;
const EDGE = Math.exp(-3.4);

/** Gauss eğrisine oturan ışık lekesinin durakları: kenarda eğim de sıfıra yaklaşır, halka izi kalmaz. */
function falloff(color: string, peak: number): [string, number][] {
  return Array.from({ length: STOPS }, (_, i) => {
    const r = i / (STOPS - 1);
    const alpha = (peak * (Math.exp(-3.4 * r * r) - EDGE)) / (1 - EDGE);
    return [`color-mix(in oklab, ${color} ${alpha.toFixed(2)}%, transparent)`, r];
  });
}

export function glow(shape: string, color: string, peak: number): string {
  return `radial-gradient(${shape}, ${falloff(color, peak).map(([c, r]) => `${c} ${(r * 100).toFixed(0)}%`).join(', ')})`;
}

/** Tuvalin bir pikseli bu kadar CSS pikseli örter. */
export const LIGHT_SCALE = 8;

/** Odanın küçük tuvaldeki ölçüsü ve ışığın (kartın) yeri (0–1). */
export interface Room {
  width: number;
  height: number;
  x: number;
  y: number;
}

/** Işığın durduğu yerden çizilen elips; yarıçaplar oda genişliğine/yüksekliğine oran. */
function pool(ctx: CanvasRenderingContext2D, room: Room, rx: number, ry: number, y: number, stops: [string, number][]): void {
  const fill = ctx.createRadialGradient(0, 0, 0, 0, 0, 1);
  for (const [color, r] of stops) fill.addColorStop(r, color);
  ctx.save();
  // Elips dışı son durağın rengiyle dolsun diye bütün odayı kaplayan dikdörtgen.
  ctx.setTransform(rx * room.width, 0, 0, ry * room.height, room.x * room.width, y * room.height);
  ctx.fillStyle = fill;
  ctx.fillRect(-4, -4, 8, 8);
  ctx.restore();
}

/** Işıksız koyu kokpit: ortası hafif açık duvar, aşağıda kararan zemin. */
export function paintRoom(ctx: CanvasRenderingContext2D, room: Room): void {
  pool(ctx, room, 1.3, 1.04, room.y, [
    ['#0d141f', 0],
    ['#0b111b', 0.22],
    ['#080d15', 0.44],
    ['#060910', 0.66],
    ['#04060b', 0.86],
    ['#030509', 1],
  ]);
  const floor = ctx.createLinearGradient(0, 0, 0, room.height);
  floor.addColorStop(0.56, 'rgb(1 2 5 / 0)');
  floor.addColorStop(0.74, 'rgb(1 2 5 / 0.34)');
  floor.addColorStop(1, 'rgb(1 2 5 / 0.72)');
  ctx.fillStyle = floor;
  ctx.fillRect(0, 0, room.width, room.height);
}

/** Bir istasyonun duvara, tavana ve zemine düşen ışığı. */
export function paintLight(ctx: CanvasRenderingContext2D, room: Room, a: string, b: string): void {
  ctx.clearRect(0, 0, room.width, room.height);
  pool(ctx, room, 0.58, 0.26, room.y + 0.4, falloff(b, 13));
  pool(ctx, room, 0.78, 0.74, room.y - 0.04, falloff(a, 52));
  pool(ctx, room, 0.46, 0.44, room.y, falloff(b, 31));
}
