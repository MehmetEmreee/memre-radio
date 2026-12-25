import { Minus, Plus } from 'lucide-react';
import { animate, motion, useMotionValue, useTransform } from 'motion/react';
import { memo, useEffect, useLayoutEffect, useMemo, useRef, useState, type PointerEvent } from 'react';
import { FM_MAX, FM_MIN, needleFrequency, stepFrequency, tuneFrequency } from '../api/actions';
import { useData } from '../api/store';
import { formatMhz, stationName } from '../lib/format';
import { flow, SPRING, useReduced, useStage } from '../lib/stage';
import { buildCards, currentCard, type Card } from '../lib/stations';

const HEIGHT = 48;
const PAD = 22;
const clampFreq = (khz: number) => Math.min(FM_MAX, Math.max(FM_MIN, khz));
const snap = (khz: number) => clampFreq(Math.round(khz / 100) * 100);
const TICKS = Array.from({ length: (FM_MAX - FM_MIN) / 100 + 1 }, (_, i) => FM_MIN + i * 100);

/** Karuselin iki kart arasındaki konumuna denk gelen frekans (FM'i olmayan kartta null). */
function flowFrequency(list: Card[], position: number): number | null {
  const at = Math.min(list.length - 1, Math.max(0, position));
  const from = list[Math.floor(at)]?.fm[0]?.freq_khz;
  const to = list[Math.ceil(at)]?.fm[0]?.freq_khz;
  if (from === undefined || to === undefined) return null;
  return from + (to - from) * (at - Math.floor(at));
}

/**
 * 87.5–108 MHz cetveli. Kutusuz, kenarlarda yumuşak solma maskeli hassas
 * gösterge; seçili frekans iğnesinde hafif localized ışıma.
 */
export const FrequencyScale = memo(function FrequencyScale() {
  const tuned = useData((d) => d.tuned);
  const all = useData((d) => d.stations);
  const unified = useData((d) => d.unified_stations);
  const stations = useMemo(() => all.filter((s) => s.band === 'fm'), [all]);
  const [box, setBox] = useState<HTMLDivElement | null>(null);
  const [width, setWidth] = useState(0);
  const [draft, setDraft] = useState<number | null>(null);
  const drag = useRef<{ x: number; freq: number; moved: boolean } | null>(null);

  useLayoutEffect(() => {
    if (!box) return;
    const measure = () => setWidth(box.clientWidth);
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(box);
    return () => observer.disconnect();
  }, [box]);

  // DAB+ çalarken iğne, eşleşen FM yayınında sönük durur.
  const base = needleFrequency(tuned, currentCard(buildCards(all, unified), tuned));
  const freq = draft ?? base;
  const fits = (width - PAD * 2) / 20.5 >= 34;
  const perKhz = fits ? (width - PAD * 2) / (FM_MAX - FM_MIN) : 0.058;
  // Dar ekranda bütün bant bir kez çizilir, iğnenin altında kayar.
  const stripWidth = fits ? width : (FM_MAX - FM_MIN) * perKhz + PAD * 2;

  // Gösterilen frekans: istasyon geçişinde karuselin konumunu izler (kartla birlikte kayar),
  // cetvelden ya da ±0,1 ile gelen değişimde kendi yayıyla gider.
  const { list, activeIndex } = useStage();
  const reduced = useReduced();
  const shown = useMotionValue(base);
  const following = useRef(false);
  /** Bırakılan iğne, sunucu yeni frekansı onaylayana dek yerinde bekler. */
  const released = useRef<number | null>(null);
  const target = list[activeIndex]?.fm[0]?.freq_khz ?? base;
  // Birden çok FM vericisi olan istasyonda çalan verici esastır.
  const settled = currentCard(buildCards(all, unified), tuned)?.id === list[activeIndex]?.id;
  const goal = settled ? base : target;

  useLayoutEffect(() => {
    if (drag.current) return;
    const now = flowFrequency(list, flow.get());
    following.current = !reduced && now !== null && Math.abs(now - shown.get()) < 30 && goal === target;
    if (following.current) return;
    if (reduced) {
      shown.jump(goal);
      return;
    }
    const waiting = released.current === goal;
    if (!waiting) released.current = null;
    const run = animate(shown, goal, { ...SPRING, restDelta: 0.5, restSpeed: 5, delay: waiting ? 0.8 : 0 });
    return () => run.stop();
  }, [goal, target, list, shown, reduced, draft === null]);

  useEffect(
    () =>
      flow.on('change', (position) => {
        if (drag.current) return;
        const now = flowFrequency(list, position);
        if (now === null) return;
        if (!following.current && Math.abs(now - shown.get()) < 30) {
          shown.stop();
          following.current = true;
        }
        if (following.current) shown.set(now);
      }),
    [list, shown],
  );

  const needleX = useTransform(shown, (khz) => (fits ? PAD + (khz - FM_MIN) * perKhz : width / 2));
  const stripX = useTransform(shown, (khz) => (fits ? 0 : width / 2 - PAD - (khz - FM_MIN) * perKhz));

  const at = (clientX: number) => FM_MIN + (clientX - box!.getBoundingClientRect().left - PAD) / perKhz;

  const show = (khz: number) => {
    setDraft(khz);
    shown.jump(khz); // hız bırakma: iğne seçilen frekansı geçip geri dönmesin
  };

  const onPointerDown = (event: PointerEvent) => {
    if (event.button !== 0 || !box) return;
    box.setPointerCapture(event.pointerId);
    drag.current = { x: event.clientX, freq: base, moved: false };
    shown.stop();
    following.current = false;
    if (fits) show(snap(at(event.clientX)));
  };
  const onPointerMove = (event: PointerEvent) => {
    const state = drag.current;
    if (!state) return;
    const delta = event.clientX - state.x;
    if (Math.abs(delta) > 3) state.moved = true;
    if (!state.moved) return;
    show(snap(fits ? at(event.clientX) : state.freq - delta / perKhz));
  };
  const onPointerUp = (event: PointerEvent) => {
    const state = drag.current;
    if (!state) return;
    drag.current = null;
    let next = draft;
    if (!state.moved) {
      // Dokunuş: o noktaya git; yakındaki istasyona yapış.
      const target = fits ? at(event.clientX) : state.freq + (event.clientX - box!.getBoundingClientRect().left - width / 2) / perKhz;
      const near = stations.find((s) => Math.abs(s.freq_khz - target) <= 7 / perKhz);
      next = near ? near.freq_khz : snap(target);
    }
    released.current = goal;
    setDraft(null);
    if (next !== null && (next !== base || tuned.band !== 'fm')) tuneFrequency(next);
  };

  const tickNodes = useMemo(() => {
    if (width <= 0) return null;
    return TICKS.map((khz) => {
      const px = PAD + (khz - FM_MIN) * perKhz;
      const major = khz % 1000 === 0;
      const half = khz % 500 === 0;
      if (fits && perKhz * 100 < 4 && !half && khz % 200 !== 0) return null;
      const label = major && (perKhz * 1000 >= 44 || khz % 2000 === 0);
      return (
        <g key={khz}>
          <line
            x1={px}
            x2={px}
            y1={major ? 14 : half ? 19 : 23}
            y2={31}
            stroke="#e2e9f4"
            strokeOpacity={major ? 0.58 : half ? 0.34 : 0.16}
          />
          {label && (
            <text x={px} y={44} textAnchor="middle" fill="#cbd5e4" fillOpacity="0.54" fontSize="10.5" fontWeight="400">
              {khz / 1000}
            </text>
          )}
        </g>
      );
    });
  }, [width, fits, perKhz]);

  const stationDots = useMemo(() => {
    if (width <= 0) return null;
    return stations.map((station) => (
      <circle key={station.id} cx={PAD + (station.freq_khz - FM_MIN) * perKhz} cy={7.5} r={2.3} fill="var(--accent-bright)" fillOpacity={0.85}>
        <title>{stationName(station)}</title>
      </circle>
    ));
  }, [width, stations, perKhz]);

  return (
    <div className="flex min-w-0 items-center gap-2">
      <button type="button" className="control-round" onClick={() => stepFrequency(-1)} aria-label="0,1 MHz geri">
        <Minus className="size-4" strokeWidth={1.5} />
      </button>
      <div
        ref={setBox}
        role="slider"
        tabIndex={0}
        aria-label="Frekans skalası"
        aria-valuemin={FM_MIN / 1000}
        aria-valuemax={FM_MAX / 1000}
        aria-valuenow={freq / 1000}
        aria-valuetext={`${formatMhz(freq)} MHz`}
        onPointerDown={onPointerDown}
        onPointerMove={onPointerMove}
        onPointerUp={onPointerUp}
        onPointerCancel={() => {
          drag.current = null;
          setDraft(null);
        }}
        onKeyDown={(event) => {
          if (event.key !== 'ArrowLeft' && event.key !== 'ArrowRight') return;
          event.preventDefault();
          event.stopPropagation();
          stepFrequency(event.key === 'ArrowRight' ? 1 : -1);
        }}
        className="relative h-12 min-w-0 flex-1 cursor-ew-resize touch-none overflow-hidden rounded-[var(--radius-sm)]"
        style={{
          WebkitMaskImage: 'linear-gradient(90deg, transparent 0%, #000 9%, #000 91%, transparent 100%)',
          maskImage: 'linear-gradient(90deg, transparent 0%, #000 9%, #000 91%, transparent 100%)',
        }}
      >
        {width > 0 && (
          <motion.div className="will-change-transform" style={{ x: stripX, width: stripWidth }}>
            <svg width={stripWidth} height={HEIGHT} aria-hidden className="block select-none">
              <line x1={0} x2={stripWidth} y1={31.5} y2={31.5} stroke="#ffffff" strokeOpacity={0.08} />
              {tickNodes}
              {stationDots}
            </svg>
          </motion.div>
        )}
        {/* Seçili frekans: ince iğne ve çizgilere düşen ışığı */}
        {width > 0 && (
          <motion.span
            aria-hidden
            data-testid="needle"
            className={`needle ${tuned.band === 'fm' ? '' : 'opacity-40'}`}
            style={{ x: needleX }}
          >
            <span className="needle-light" />
            <span className="needle-line" />
          </motion.span>
        )}
        {draft !== null && (
          <span className="pointer-events-none absolute top-0.5 right-6 rounded bg-black/65 px-1.5 py-0.5 text-[12px] font-medium text-[var(--accent-bright)] tabular-nums">
            {formatMhz(draft)}
          </span>
        )}
      </div>
      <button type="button" className="control-round" onClick={() => stepFrequency(1)} aria-label="0,1 MHz ileri">
        <Plus className="size-4" strokeWidth={1.5} />
      </button>
    </div>
  );
});
