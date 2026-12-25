import { ImagePlus, Radio } from 'lucide-react';
import { motion, useMotionValue, useTransform, type MotionValue } from 'motion/react';
import { memo, useCallback, useEffect, useLayoutEffect, useRef, useState, type PointerEvent } from 'react';
import { choiceWaiting, chooseCard, keepBrowsing, selectedCard, settleChoice, toggleScan } from '../api/actions';
import { getState, setState, useApp, useData, type View } from '../api/store';
import type { Band } from '../api/types';
import { DEFAULT_A, DEFAULT_B, glow } from '../design/light';
import { enamel, StationArt } from '../design/StationArt';
import { useAmbientColors } from '../lib/ambient';
import { formatMhz } from '../lib/format';
import { browsing, clamp, flow, holdFlow, placeFlow, smooth, stageLight, travel, useFlowCenter, useReduced, useStage } from '../lib/stage';
import { buildCards, cardArt, cardSource, inView, sourceStation, type Card } from '../lib/stations';
import { BAND_LABEL, SourceBadges } from './SourceBadge';

/** Tekerleğin bırakıldığı, bu kadar ms olay gelmeyince anlaşılır. */
const WHEEL_IDLE = 140;
/** Bir istasyonluk sürükleme mesafesi (kart genişliğine oran): kart parmağın altında kalır. */
const STEP = 0.7;
/** Savurma, hız bu sürede (sn) sönüyormuş gibi hesaplanan yere gider. */
const PROJECTION = 0.18;
/** Hız, parmağın son bu kadar ms'lik izinden ölçülür. */
const VELOCITY_WINDOW = 90;
/** Yalnız sahneye girebilecek kartlar DOM'da tutulur. */
const WINDOW_RADIUS = 6;
/** Dururken bu kadar karta kadar komşular önceden boyanır. */
const READY_RADIUS = 2;

const WIDE_QUERY = '(orientation: landscape) and (min-width: 640px)';

/* Kartın yolu. Bütün eğriler |d| = 1'de kırılmadan birleşir; kart yana otururken takılmaz. */
const settle = (d: number) => {
  const t = clamp(d, -1, 1);
  return 1.5 * t - 0.5 * t * t * t;
};
const pathX = (d: number) => 0.34 * d + 0.48 * settle(d);
const pathTurn = (d: number) => Math.sign(d) * smooth(Math.abs(d));
const pathScale = (d: number) => {
  const ad = Math.abs(d);
  return 1 - smooth(ad) * 0.22 - clamp(ad - 1, 0, 3) * 0.06;
};

/** Zemindeki yansıma: kartın alt kenarından aynalanır, uzaklaştıkça bulanıklaşıp söner. */
function Reflection({ a, b, url, height, size }: { a: string; b: string; url: string | null; height: number; size: number }) {
  return (
    <span aria-hidden className="card-reflection" style={{ height }}>
      <span
        className="block w-full rounded-[11%] bg-cover bg-center"
        style={{
          height: size,
          transform: 'scaleY(-1)',
          backgroundImage: `${url ? `url("${encodeURI(url)}"), ` : ''}${enamel(a, b)}`,
        }}
      />
    </span>
  );
}

const CoverCard = memo(function CoverCard(props: {
  card: Card;
  source: Band;
  index: number;
  width: number;
  floor: number;
  /** Bu uzaklıktan (kart) ötesi çizilmez. */
  reach: MotionValue<number>;
  isWide: MotionValue<number>;
  /** Sırası yaklaşan kart: sahneye girmeden boyanır, geçişin ortasında ilk boyama beklenmez. */
  ready: boolean;
  active: boolean;
  a: string;
  b: string;
  image?: string | null;
  logoTarget: string;
  onSelect: (index: number) => void;
  onLogo: (stationId: string) => void;
}) {
  const { card, source, index, width, floor, reach, isWide, ready, active, a, b, onSelect, onLogo } = props;
  const offset = useTransform(flow, (p) => index - p);
  const x = useTransform(offset, (d) => pathX(d) * width);
  const rotateY = useTransform(offset, (d) => pathTurn(d) * -44);
  const scale = useTransform(offset, pathScale);
  // Öndeki kart en üstte; her adımda yalnız ortayı geçen kartın sırası değişir (sıra değişimi
  // Safari'de katman ağacını yeniden kurdurur, her karede değişirse kasar).
  const zIndex = useTransform(flow, (p) => 1000 + (index <= Math.round(p) ? index : -index));
  // Kalınlık: camın arka yüzü, kart döndükçe dış kenardan görünür.
  const slab = useTransform(offset, (d) => pathTurn(d) * width * 0.018);
  // Kart dönerken camdaki parıltı ortadan (gloss) dış kenara (shade katmanının içinde) geçer.
  // Tek bir parıltıyı yüzeyde kaydırmak her karede yuvarlak maske isterdi.
  const gloss = useTransform(offset, (d) => 1 - smooth(Math.abs(d) * 1.15));
  const shade = useTransform(offset, (d) => smooth(Math.abs(d)));
  const shadeSide = useTransform(offset, (d): number => (d < 0 ? -1 : 1));
  const lift = useTransform(offset, (d) => smooth(1 - Math.abs(d) * 1.25));
  const visibility = useTransform([offset, reach], ([d, limit]: number[]) => (Math.abs(d!) > limit! && !ready ? 'hidden' : 'visible'));
  // Masaüstü: orta + iki komşu kart tam görünür, daha uzaktakiler kenara değmeden söner.
  const opacity = useTransform([offset, isWide], ([d, wide]: number[]) => {
    const ad = Math.abs(d!);
    if (!wide) return clamp(5 - ad, 0, 1);
    return 1 - smooth((ad - 1) / 0.4);
  });
  const art = cardArt(card, props.image);
  const fm = card.fm[0];
  const freq = fm ? `${formatMhz(fm.freq_khz)} MHz` : (card.dab[0]?.ensemble ?? 'DAB+');

  return (
    <motion.div
      data-testid="station-card"
      data-active={active}
      className="absolute top-0 left-1/2 will-change-transform"
      style={{ '--ca': a, '--cb': b, width, marginLeft: -width / 2, x, rotateY, scale, zIndex, opacity, visibility } as never}
    >
      <Reflection a={a} b={b} url={art.image ?? art.station.logo_url ?? null} height={floor} size={width} />
      <button
        type="button"
        onClick={() => onSelect(index)}
        aria-current={active}
        aria-label={`${card.name}, ${freq}, ${BAND_LABEL[source]}`}
        className="relative block w-full rounded-[11%] outline-offset-4"
      >
        <span data-testid={active ? 'hero-art' : undefined} className="card-body relative block" style={{ width, height: width }}>
          <span aria-hidden className="card-contact" />
          <span aria-hidden className="card-shadow" />
          <motion.span aria-hidden className="card-lift" style={{ opacity: lift }} />
          <motion.span aria-hidden className="card-slab" style={{ x: slab }} />
          <span className="card-face">
            <StationArt
              station={art.station}
              name={card.name}
              freqKhz={fm?.freq_khz ?? art.station.freq_khz}
              image={art.image}
              className="size-full"
            />
            <SourceBadges card={card} active={source} className="card-chip absolute top-3 left-3 rounded-[var(--radius-sm)] p-1" />
          </span>
          <motion.span aria-hidden className="card-gloss" style={{ opacity: gloss }} />
          <motion.span aria-hidden className="card-shade" style={{ opacity: shade, scaleX: shadeSide }} />
        </span>
        <span className="sr-only">
          {card.name} {freq}
        </span>
      </button>
      {active && (
        <motion.button
          type="button"
          onClick={() => onLogo(art.station.logo_source === 'manual' ? art.station.id : props.logoTarget)}
          aria-label="Logo Yükle / Değiştir"
          title="Logo Yükle / Değiştir"
          className="absolute right-2 grid size-11 place-items-center rounded-full will-change-[opacity]"
          style={{ top: width - 52, opacity: lift }}
        >
          <span className="card-chip grid size-9 place-items-center rounded-full text-[var(--ink-primary)] transition-colors hover:!bg-black/80">
            <ImagePlus className="size-4" strokeWidth={1.6} />
          </span>
        </motion.button>
      )}
    </motion.div>
  );
});

const POOL = glow('50% 50% at 50% 50%', 'var(--amb-b)', 46);

/** Kartın önündeki parlak zemine düşen, kartla birlikte kayan ışık. */
const FloorLight = memo(function FloorLight({ index, b, width, floor }: { index: number; b: string; width: number; floor: number }) {
  const x = useTransform(flow, (p) => pathX(index - p) * width);
  const opacity = useTransform(flow, (p) => smooth(1 - Math.abs(index - p)));
  const height = Math.min(floor * 2, width * 0.3);
  return (
    <motion.span
      aria-hidden
      className="ambient-transition pointer-events-none absolute left-1/2 will-change-transform"
      style={
        {
          '--amb-b': b,
          top: width - height / 2,
          width: width * 1.5,
          marginLeft: width * -0.75,
          height,
          x,
          opacity,
          background: POOL,
        } as never
      }
    />
  );
});

/** Yatay 3B "cover flow" istasyon karuseli. */
export function CoverFlow({ view, onLogo }: { view: View; onLogo: (stationId: string) => void }) {
  const tuned = useData((d) => d.tuned);
  const auto = useData((d) => d.settings.dab_fm_auto);
  const scanning = useData((d) => d.scan.status === 'running');
  const slideshow = useData((d) => d.dab.slideshow_url);
  const favoritesOnly = useApp((s) => s.favoritesOnly);
  const pendingId = useApp((s) => s.pendingId);
  const ambient = useAmbientColors();
  const { list, active, activeIndex } = useStage();
  const activeId = active?.id;
  const reduced = useReduced();
  const windowCenter = useFlowCenter();
  // Hareket durunca sıradaki kartlar hazırlanır; art arda gezerken hazırlık araya girmez.
  const [readyCenter, setReadyCenter] = useState(windowCenter);
  useEffect(() => {
    const id = window.setTimeout(() => setReadyCenter(windowCenter), 260);
    return () => window.clearTimeout(id);
  }, [windowCenter]);

  const stations = useData((d) => d.stations);
  const unified = useData((d) => d.unified_stations);
  const anyInView = buildCards(stations, unified).some((c) => inView(c, view));

  const [stage, setStage] = useState<HTMLDivElement | null>(null);
  const [width, setWidth] = useState(0);
  const isWide = useMotionValue(typeof window !== 'undefined' && window.matchMedia(WIDE_QUERY).matches ? 1 : 0);
  const reach = useMotionValue(1.42);
  const [floor, setFloor] = useState(0);
  const placed = useRef<{ id: string | undefined; index: number } | null>(null);
  const drag = useRef<{ x: number; start: number; moved: boolean; trail: { time: number; at: number }[] } | null>(null);
  const suppressClick = useRef(false);
  const wheelTimer = useRef<number | undefined>(undefined);
  const listRef = useRef(list);
  listRef.current = list;
  const widthRef = useRef(width);
  widthRef.current = width;

  useLayoutEffect(() => {
    if (!stage) return;
    const measure = () => {
      const { clientWidth: w, clientHeight: h } = stage;
      const wide = window.matchMedia(WIDE_QUERY).matches;
      isWide.set(wide ? 1 : 0);
      // Masaüstü/yatayda iki komşu kartın tamamı iç kesiksiz sığar (0,375 × sahne).
      const ratio = wide ? 0.375 : w < 600 ? 0.62 : 0.44;
      const size = Math.round(clamp(Math.min(w * ratio, h - 28), 96, 368));
      setWidth(size);
      // Yansıma, kartın altında kalan yeri aşmaz (sayfa kaymaz, yazıya binmez).
      setFloor(Math.round(clamp(wide ? (h - size) / 2 - 2 : h - size - 16, 12, size * 0.46)));
      let limit = 1.42;
      if (!wide) while (limit < WINDOW_RADIUS && pathX(limit) * size - (size * pathScale(limit)) / 2 < w / 2) limit += 0.1;
      reach.set(limit);
    };
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(stage);
    return () => observer.disconnect();
  }, [stage, isWide, reach]);

  // Dışarıdan istasyon değişince (ileri/geri, frekans, başka cihaz) ortala.
  useLayoutEffect(() => {
    if (!drag.current) browsing.set(0);
    const before = placed.current;
    if (activeIndex < 0) {
      if (flow.get() > list.length - 1) placeFlow(Math.max(0, list.length - 1));
      return;
    }
    placed.current = { id: activeId, index: activeIndex };
    if (!before) placeFlow(activeIndex);
    else if (drag.current) return;
    // Tarama araya yeni istasyon ekleyince aynı kart yerinden oynamaz.
    else if (before.id === activeId && before.index !== activeIndex) placeFlow(flow.get() + activeIndex - before.index);
    else travel(activeIndex, reduced);
  }, [activeId, activeIndex, list.length, reduced]);

  useEffect(
    () => () => {
      window.clearTimeout(wheelTimer.current);
      browsing.set(0);
      settleChoice();
    },
    [],
  );

  const commit = useCallback(
    (index: number, velocity?: number) => {
      const items = listRef.current;
      const target = clamp(index, 0, items.length - 1);
      travel(target, reduced, velocity);
      const card = items[target];
      const data = getState().data;
      if (!card || !data) return;
      const selected = selectedCard(buildCards(data.stations, data.unified_stations));
      if (selected?.id !== card.id || choiceWaiting() || (!getState().pendingId && !data.tuned.playing)) chooseCard(card);
      browsing.set(0);
    },
    [reduced],
  );

  // Fare tekeri / izleme dörtgeni (React'in wheel olayı pasif olduğundan yerel dinleyici).
  useEffect(() => {
    if (!stage) return;
    const onWheel = (event: WheelEvent) => {
      const items = listRef.current;
      if (items.length < 2) return;
      event.preventDefault();
      const delta = Math.abs(event.deltaX) > Math.abs(event.deltaY) ? event.deltaX : event.deltaY;
      const pixels = delta * (event.deltaMode === 1 ? 24 : 1);
      keepBrowsing();
      holdFlow();
      browsing.set(1);
      const next = clamp(flow.get() + pixels / Math.max(120, widthRef.current * STEP), -0.3, items.length - 0.7);
      flow.set(next);
      window.clearTimeout(wheelTimer.current);
      wheelTimer.current = window.setTimeout(() => commit(Math.round(flow.get())), WHEEL_IDLE);
    };
    stage.addEventListener('wheel', onWheel, { passive: false });
    return () => stage.removeEventListener('wheel', onWheel);
  }, [stage, commit]);

  const onPointerDown = (event: PointerEvent) => {
    suppressClick.current = false;
    if (event.button !== 0 || list.length < 2) return;
    holdFlow();
    window.clearTimeout(wheelTimer.current);
    drag.current = { x: event.clientX, start: flow.get(), moved: false, trail: [{ time: event.timeStamp, at: flow.get() }] };
  };
  const onPointerMove = (event: PointerEvent) => {
    const state = drag.current;
    if (!state) return;
    const delta = event.clientX - state.x;
    if (!state.moved) {
      if (Math.abs(delta) < 6) return;
      state.moved = true;
      // Eşiği aşan pay geri alınır; kart ilk hareketinde sıçramaz.
      state.x += Math.sign(delta) * 6;
      suppressClick.current = true;
      browsing.set(1);
      keepBrowsing();
      stage?.setPointerCapture(event.pointerId);
    }
    const last = list.length - 1;
    let next = state.start - (event.clientX - state.x) / (width * STEP);
    // Listenin ucunda giderek sertleşen lastik.
    if (next < 0) next = next / (1 - next * 1.8);
    if (next > last) next = last + (next - last) / (1 + (next - last) * 1.8);
    state.trail.push({ time: event.timeStamp, at: next });
    while (state.trail.length > 2 && event.timeStamp - state.trail[0]!.time > VELOCITY_WINDOW) state.trail.shift();
    flow.set(next);
  };
  const release = (event: PointerEvent) => {
    const state = drag.current;
    if (!state) return;
    drag.current = null;
    if (!state.moved) {
      // Dokunuş hareketi durdurduysa sürsün; karta dokunulduysa seçimi ardından gelen tıklama yapar.
      travel(activeIndex >= 0 ? activeIndex : Math.round(state.start), reduced);
      return;
    }
    const first = state.trail[0]!;
    const end = state.trail[state.trail.length - 1]!;
    const idle = event.timeStamp - end.time > 80;
    const velocity = idle ? 0 : clamp(((end.at - first.at) / Math.max(16, end.time - first.time)) * 1000, -16, 16);
    commit(Math.round(end.at + clamp(velocity * PROJECTION, -3, 3)), velocity);
  };

  if (!anyInView) {
    return (
      <div className="grid min-h-0 flex-1 place-items-center px-5">
        <section className="surface-glass flex w-full max-w-sm flex-col items-center gap-4 rounded-[var(--radius-xl)] p-7 text-center short:gap-3 short:p-5">
          <Radio className="size-9 text-[var(--accent-bright)]" strokeWidth={1.3} />
          <p className="text-[length:var(--text-sm)] text-[var(--ink-secondary)]">Henüz istasyon yok — tarama ile başlayın</p>
          <button
            type="button"
            onClick={() => void toggleScan()}
            disabled={scanning}
            className="control-primary h-11 rounded-full px-7 text-[length:var(--text-sm)] font-medium"
          >
            {scanning ? 'Taranıyor…' : 'İstasyonları Tara'}
          </button>
        </section>
      </div>
    );
  }

  return (
    <section
      aria-label="İstasyonlar"
      className="relative flex min-h-[124px] min-w-0 flex-1 flex-col self-stretch portrait:max-h-[min(calc(62vw+64px),420px)] flat:min-h-0"
    >
      {favoritesOnly && (
        <button
          type="button"
          onClick={() => setState({ favoritesOnly: false })}
          className="control-key control-key-active absolute top-1 left-1/2 z-[200] flex min-h-11 -translate-x-1/2 items-center rounded-full px-4 text-[12px] font-medium"
        >
          Favoriler ✕
        </button>
      )}
      {list.length === 0 ? (
        <p className="m-auto px-5 py-8 text-center text-[length:var(--text-sm)] text-[var(--ink-tertiary)]">
          Favori istasyon yok. Kalbe dokunarak ekleyin.
        </p>
      ) : (
        <div
          ref={setStage}
          data-testid="coverflow"
          className="flex min-h-0 flex-1 cursor-grab touch-pan-y flex-col justify-center portrait:justify-start portrait:pt-3.5 [overflow-x:clip] active:cursor-grabbing"
          onPointerDown={onPointerDown}
          onPointerMove={onPointerMove}
          onPointerUp={release}
          onPointerCancel={release}
          onClickCapture={(event) => {
            if (!suppressClick.current) return;
            suppressClick.current = false;
            event.stopPropagation();
          }}
        >
          {width > 0 && (
            <motion.div className="relative w-full shrink-0 perspective-[1100px]" style={{ height: width, opacity: stageLight }}>
              {list.map((card, index) =>
                Math.abs(index - windowCenter) > 1 ? null : (
                  <FloorLight
                    key={card.id}
                    index={index}
                    b={(index === activeIndex && !pendingId ? ambient.b : card.primary.accent_color) ?? DEFAULT_B}
                    width={width}
                    floor={floor}
                  />
                ),
              )}
              {list.map((card, index) => {
                if (Math.abs(index - windowCenter) > WINDOW_RADIUS && index !== activeIndex) return null;
                const playing = card.id === activeId && !pendingId;
                const source = cardSource(card, tuned, playing, auto);
                return (
                  <CoverCard
                    key={card.id}
                    card={card}
                    source={source}
                    index={index}
                    width={width}
                    floor={floor}
                    reach={reach}
                    isWide={isWide}
                    ready={Math.abs(index - readyCenter) <= READY_RADIUS}
                    active={card.id === activeId}
                    a={(card.id === activeId && !pendingId ? ambient.a : card.primary.dominant_color) ?? DEFAULT_A}
                    b={(card.id === activeId && !pendingId ? ambient.b : card.primary.accent_color) ?? DEFAULT_B}
                    image={playing && source === 'dab' ? slideshow : null}
                    logoTarget={sourceStation(card, source, tuned.station_id).id}
                    onSelect={commit}
                    onLogo={onLogo}
                  />
                );
              })}
            </motion.div>
          )}
        </div>
      )}
    </section>
  );
}
