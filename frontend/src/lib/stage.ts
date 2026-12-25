import { animate, motionValue, useReducedMotion } from 'motion/react';
import { useEffect, useMemo, useState } from 'react';
import { selectedCard } from '../api/actions';
import { useApp } from '../api/store';
import { buildCards, visibleCards, type Card } from './stations';

/**
 * Sahnenin tek ekseni. Kartlar, ortam ışığı, istasyon yazıları ve frekans iğnesi aynı
 * konum değerinden sürülür; bu yüzden sürüklerken, bırakırken ve düğmeyle geçerken
 * hepsi birlikte hareket eder ve her an yön değiştirebilir. Birim: kart sırası.
 */
export const flow = motionValue(0);
/** Sahne ışığı (0–1): uzak sıçramalarda kısılır, varınca açılır. */
export const stageLight = motionValue(1);

/** 1: kartları parmak ya da tekerlek geziyor, ortadaki istasyon henüz seçilmedi. */
export const browsing = motionValue(0);

/** Kesilen hareketin hızını devralan, çok hafif canlı (ζ≈0,82) yay. */
export const SPRING = {
  type: 'spring',
  visualDuration: 0.36,
  bounce: 0.18,
  restDelta: 0.0005,
  restSpeed: 0.005,
} as const;
/** Bu kadar karttan uzağa gidilirken aradakiler gösterilmez. */
const FAR = 6;

export const clamp = (value: number, min: number, max: number) => Math.min(max, Math.max(min, value));
/** 0–1 arası; iki ucunda da eğimi sıfır olan yumuşak basamak. */
export const smooth = (t: number) => {
  const c = clamp(t, 0, 1);
  return c * c * (3 - 2 * c);
};

let goal: number | null = null;
let run = 0;
/** Uzak sıçrama ışığı kısarken yeni bir hedef gelirse kısılma baştan başlamaz. */
let dimming = false;

/** Parmak ya da tekerlek devraldığında sürmekte olan hareketi bulunduğu yerde durdurur. */
export function holdFlow(): void {
  run += 1;
  goal = null;
  dimming = false;
  flow.stop();
  stageLight.stop();
  if (stageLight.get() < 1) animate(stageLight, 1, { duration: 0.16 });
}

/** Geçiş yapmadan yerleştirir (ilk açılış, liste değişimi). */
export function placeFlow(index: number): void {
  holdFlow();
  flow.jump(index);
}

/** Karta gider; `velocity` (kart/sn) verilmezse o anki hız sürer. */
export function travel(target: number, reduced: boolean, velocity = flow.getVelocity()): void {
  if (goal === target) return;
  const distance = target - flow.get();
  const waited = dimming;
  // Hızlı gezerken kart hedefin gerisinde kalabilir; aynı yöne akış sürerken sıçrama yapılmaz.
  const chasing = velocity * distance > 0 && Math.abs(distance) <= FAR * 2;
  if (!reduced && (Math.abs(distance) <= FAR || chasing)) {
    holdFlow();
    goal = target;
    animate(flow, target, { ...SPRING, velocity }).then(() => {
      if (goal === target) goal = null;
    });
    return;
  }
  holdFlow();
  if (Math.abs(distance) < 0.001) return;
  goal = target;
  const id = run;
  const arrive = () => {
    if (id !== run) return;
    dimming = false;
    if (reduced) flow.jump(target);
    else {
      flow.jump(target - Math.sign(distance) * 1.6);
      animate(flow, target, SPRING);
    }
    animate(stageLight, 1, { duration: 0.26, ease: 'easeOut' }).then(() => {
      if (id === run) goal = null;
    });
  };
  if (waited || stageLight.get() < 1) {
    // Art arda basış: önceki sıçrama daha bitmeden yeni karta beklemeden geç.
    stageLight.stop();
    arrive();
    return;
  }
  dimming = true;
  void animate(stageLight, 0, { duration: 0.1, ease: 'easeIn' }).then(arrive);
}

/** Sahnenin ortasındaki sıra; yalnızca tam sayı değişince yeniden çizer. */
export function useFlowCenter(): number {
  const [center, setCenter] = useState(() => Math.max(0, Math.round(flow.get())));
  useEffect(() => {
    const update = (value: number) => setCenter(Math.max(0, Math.round(value)));
    update(flow.get());
    return flow.on('change', update);
  }, []);
  return center;
}

/** Henüz seçilmeden ortaya getirilmiş kart gezilirken true. */
export function useBrowsing(): boolean {
  const [value, setValue] = useState(false);
  useEffect(() => browsing.on('change', (v) => setValue(v > 0)), []);
  return value;
}

const NONE: Card[] = [];

/** Karuselde görünen kartlar ve etkin (seçilen ya da çalan) kart. */
export function useStage(): { list: Card[]; active: Card | undefined; activeIndex: number } {
  const stations = useApp((s) => s.data?.stations);
  const unified = useApp((s) => s.data?.unified_stations);
  const view = useApp((s) => s.view);
  const favoritesOnly = useApp((s) => s.favoritesOnly);
  useApp((s) => s.data?.tuned);
  useApp((s) => s.pendingId);
  const cards = stations && unified ? buildCards(stations, unified) : NONE;
  const list = useMemo(() => visibleCards(cards, view, favoritesOnly), [cards, view, favoritesOnly]);
  const active = selectedCard(cards);
  return { list, active, activeIndex: active ? list.findIndex((c) => c.id === active.id) : -1 };
}

export const useReduced = () => useReducedMotion() ?? false;
