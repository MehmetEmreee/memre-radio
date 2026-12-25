import { animate, frame, useMotionValue, type AnimationPlaybackControls } from 'motion/react';
import { useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import { useApp } from '../api/store';
import { useAmbientColors } from '../lib/ambient';
import { flow, smooth, stageLight, useFlowCenter, useReduced, useStage } from '../lib/stage';
import { DEFAULT_A, DEFAULT_B, LIGHT_SCALE, paintLight, paintRoom, type Room } from './light';

/** Bir istasyonun hazır boyanmış ışığı; geçişte yalnız saydamlığı değişir. */
interface Light {
  /** Karuseldeki sıra; istasyon yoksa -1 (hep yanar). */
  index: number;
  a: string;
  b: string;
  ctx: CanvasRenderingContext2D;
  run?: AnimationPlaybackControls;
}

const mix = (from: string, to: string, t: number) => `color-mix(in oklab, ${to} ${(t * 100).toFixed(1)}%, ${from})`;

function sheet(room: Room): CanvasRenderingContext2D {
  const canvas = document.createElement('canvas');
  canvas.width = room.width;
  canvas.height = room.height;
  return canvas.getContext('2d')!;
}

/**
 * Koyu kokpit zemini ve kartların odaya verdiği ışık. Komşu kartların ışıkları karuselin
 * konumuyla karışır; renk ortamı parmağı geriden izlemez, onunla birlikte döner.
 *
 * Oda ve ışıklar çok yumuşak olduğundan küçük tek tuvalde karıştırılıp büyütülür. Aynı
 * görüntüyü üst üste tam ekran degradelerle kurmak 5K ekranda kare süresinin çoğunu yiyordu.
 */
export function AmbientBackdrop() {
  const level = useApp((s) => (s.data && !s.data.audio.muted ? (s.metrics?.audio_level ?? 0) : 0));
  const ambient = useAmbientColors();
  const { list, activeIndex } = useStage();
  // Seçilen istasyon çalmaya başlayana dek "ambient" hâlâ eskisinin rengidir.
  const pending = useApp((s) => s.pendingId !== null);
  const center = useFlowCenter();
  const reduced = useReduced();
  const strength = 0.78 + Math.min(1, Math.max(0, level)) * 0.22;
  const power = useMotionValue(strength);
  const canvas = useRef<HTMLCanvasElement>(null);
  const [room, setRoom] = useState<Room | null>(null);
  const lights = useRef(new Map<string, Light>());

  useEffect(() => {
    const run = animate(power, strength, { duration: 0.7, ease: 'easeOut' });
    return () => run.stop();
  }, [power, strength]);

  useLayoutEffect(() => {
    const element = canvas.current!;
    const measure = () => {
      const style = getComputedStyle(element);
      const origin = (axis: string) => parseFloat(style.getPropertyValue(`--ambient-origin-${axis}`)) / 100;
      setRoom({
        width: Math.max(1, Math.round(element.clientWidth / LIGHT_SCALE)),
        height: Math.max(1, Math.round(element.clientHeight / LIGHT_SCALE)),
        x: origin('x'),
        y: origin('y'),
      });
    };
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(element);
    return () => observer.disconnect();
  }, []);

  /** Odayı ve yanan ışıkları tek tuvalde birleştirir; ancak bir şey değişince, kare başına bir kez çalışır. */
  const compose = useMemo(() => {
    if (!room) return null;
    const wall = sheet(room);
    paintRoom(wall, room);
    return () => {
      const element = canvas.current;
      if (!element) return;
      if (element.width !== room.width) element.width = room.width;
      if (element.height !== room.height) element.height = room.height;
      const ctx = element.getContext('2d', { alpha: false })!;
      ctx.globalAlpha = 1;
      ctx.drawImage(wall.canvas, 0, 0);
      const base = power.get() * (0.2 + 0.8 * stageLight.get());
      for (const light of lights.current.values()) {
        const alpha = base * (light.index < 0 ? 1 : smooth(1 - Math.abs(light.index - flow.get())));
        if (alpha <= 0.001) continue;
        ctx.globalAlpha = Math.min(1, alpha);
        ctx.drawImage(light.ctx.canvas, 0, 0);
      }
    };
  }, [room, power]);

  useLayoutEffect(() => {
    if (!compose) return;
    compose();
    const schedule = () => frame.render(compose);
    const off = [flow, power, stageLight].map((value) => value.on('change', schedule));
    return () => off.forEach((stop) => stop());
  }, [compose, power]);

  // Yakındaki istasyonların ışıklarını hazırlar. Aynı kartta yeni DAB+ görseli gelince renk akar.
  useLayoutEffect(() => {
    if (!room || !compose) return;
    const wanted = new Map<string, { index: number; a: string; b: string }>();
    if (activeIndex < 0) wanted.set('', { index: -1, a: ambient.a, b: ambient.b });
    else
      for (let index = Math.max(0, center - 1); index <= Math.min(list.length - 1, center + 1); index += 1) {
        const card = list[index]!;
        const active = index === activeIndex && !pending;
        wanted.set(card.id, {
          index,
          a: (active ? ambient.a : card.primary.dominant_color) ?? DEFAULT_A,
          b: (active ? ambient.b : card.primary.accent_color) ?? DEFAULT_B,
        });
      }
    for (const [id, light] of lights.current) {
      if (wanted.has(id)) continue;
      light.run?.stop();
      lights.current.delete(id);
    }
    for (const [id, { index, a, b }] of wanted) {
      let light = lights.current.get(id);
      const resized = light && (light.ctx.canvas.width !== room.width || light.ctx.canvas.height !== room.height);
      if (!light || resized) {
        light?.run?.stop();
        light = { index, a, b, ctx: sheet(room) };
        lights.current.set(id, light);
        paintLight(light.ctx, room, a, b);
      }
      light.index = index;
      if (light.a === a && light.b === b) continue;
      light.run?.stop();
      const target = light;
      const from = { a: light.a, b: light.b };
      const paint = (t: number) => {
        // Yarıda kesilirse akış kaldığı renkten sürsün.
        target.ctx.fillStyle = mix(from.a, a, t);
        target.a = t < 1 ? String(target.ctx.fillStyle) : a;
        target.ctx.fillStyle = mix(from.b, b, t);
        target.b = t < 1 ? String(target.ctx.fillStyle) : b;
        paintLight(target.ctx, room, target.a, target.b);
        frame.render(compose);
      };
      if (reduced) paint(1);
      else target.run = animate(0, 1, { duration: 0.9, ease: [0.25, 0.1, 0.25, 1], onUpdate: paint });
    }
    compose();
  }, [room, compose, list, activeIndex, pending, center, ambient.a, ambient.b, reduced]);

  return (
    <div aria-hidden className="pointer-events-none fixed inset-0 -z-10 overflow-hidden bg-[var(--surface-canvas)]">
      <canvas ref={canvas} data-testid="ambient" className="absolute inset-0 size-full" />
      <div className="dither absolute inset-0" />
    </div>
  );
}
