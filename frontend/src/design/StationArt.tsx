import { AnimatePresence, motion } from 'motion/react';
import { memo, useEffect, useState } from 'react';
import type { Station } from '../api/types';
import { FM_MAX, FM_MIN } from '../api/actions';
import { formatMhz, stationName } from '../lib/format';
import { DEFAULT_A, DEFAULT_B } from './light';

/** Bu oturumda yüklenmiş görsel adresleri (tekrar geçişte anında göstermek için). */
const loadedUrls = new Set<string>();
function rememberLoaded(url: string) {
  if (loadedUrls.size > 200) {
    const first = loadedUrls.values().next().value;
    if (first) loadedUrls.delete(first);
  }
  loadedUrls.add(url);
}

function monogram(name: string, freqKhz: number): string {
  const words = name.split(/[\s\-_.]+/).filter((w) => /\p{L}|\p{N}/u.test(w));
  if (!words.length) return formatMhz(freqKhz);
  const letters =
    words.length === 1 ? words[0]!.slice(0, 2) : words.slice(0, 2).map((w) => w[0]).join('');
  return letters.toLocaleUpperCase('tr-TR');
}

/** Kart yüzündeki dalganın çıktığı yer: istasyonun 87,5–108 bandındaki konumu (%). */
const bandPosition = (khz: number) => (khz >= FM_MIN && khz <= FM_MAX ? 14 + ((khz - FM_MIN) / (FM_MAX - FM_MIN)) * 72 : 50);

/** İstasyon renginden, tepeden aydınlatılmış mine yüzey. */
export function enamel(a: string, b: string, x = 50): string {
  return [
    'radial-gradient(110% 62% at 50% -14%, rgb(255 255 255 / 0.3), rgb(255 255 255 / 0.1) 46%, transparent)',
    `radial-gradient(88% 74% at ${x.toFixed(1)}% 108%, color-mix(in oklab, ${b} 74%, transparent), color-mix(in oklab, ${b} 26%, transparent) 48%, transparent)`,
    `linear-gradient(180deg, color-mix(in oklab, ${a} 66%, ${b}), ${a} 52%, color-mix(in oklab, ${a} 72%, #04060b))`,
  ].join(', ');
}

const RINGS = [17, 27, 38, 50, 63, 77, 92, 108];

/** Özel logo / MOT görseli; yoksa istasyon renginden mine yüzey üzerinde monogram. */
export const StationArt = memo(function StationArt(props: {
  station: Station | undefined;
  freqKhz: number;
  /** Birleşik istasyon adı (monogram için). */
  name?: string;
  thumb?: boolean;
  /** Logonun yerine geçen görsel (ör. DAB+ slayt gösterisi). */
  image?: string | null;
  className?: string;
}) {
  const { station, thumb, image } = props;
  const src = image ?? (thumb ? station?.logo_thumb_url : null) ?? station?.logo_url ?? null;
  const stationKey = station?.id ?? String(props.freqKhz);
  const [broken, setBroken] = useState<string | null>(null);
  const [displayed, setDisplayed] = useState<{ key: string; url: string | null }>({
    key: stationKey,
    url: src,
  });

  useEffect(() => {
    setBroken(null);
    if (!src) {
      setDisplayed({ key: stationKey, url: null });
      return;
    }
    const sameStation = displayed.key === stationKey;
    const hasPrevious = sameStation && displayed.url && displayed.url !== src;
    if (!hasPrevious || src.startsWith('data:') || loadedUrls.has(src)) {
      setDisplayed({ key: stationKey, url: src });
      return;
    }
    // Yeni MOT slaytı gelince eskisini koruyup yenisini bellekte çöz, sonra yumuşakça değiştir.
    let cancelled = false;
    const preload = new Image();
    preload.decoding = 'async';
    const commit = () => {
      if (cancelled) return;
      rememberLoaded(src);
      setDisplayed({ key: stationKey, url: src });
    };
    preload.onload = () => {
      if (typeof preload.decode === 'function') {
        preload.decode().then(commit, commit);
      } else {
        commit();
      }
    };
    preload.onerror = () => {
      if (!cancelled) setBroken(src);
    };
    preload.src = src;
    return () => {
      cancelled = true;
    };
  }, [src, stationKey]);

  const activeUrl = displayed.key === stationKey ? displayed.url : src;
  const shown = activeUrl && broken !== activeUrl ? activeUrl : null;
  const text = monogram(props.name ?? (station ? stationName(station) : ''), props.freqKhz);
  const a = station?.dominant_color ?? DEFAULT_A;
  const b = station?.accent_color ?? DEFAULT_B;
  const x = bandPosition(props.freqKhz);
  // Kareye oturmayan DAB+ slaytı siyah şeritler yerine kendi bulanık kopyasının üstünde durur.
  const contain = !!image || station?.logo_source === 'dab_mot';

  return (
    <div
      className={`relative grid place-items-center overflow-hidden ${props.className ?? ''}`}
      style={{ containerType: 'size', background: enamel(a, b, x) }}
    >
      {!shown && (
        <svg aria-hidden viewBox="0 0 100 100" className="absolute inset-0 size-full">
          {/* Yüzeye işlenmiş oluklar: koyu kesik + hemen altında ışık alan kenar */}
          <g fill="none" strokeWidth="0.3">
            {RINGS.map((r, i) => (
              <g key={r} opacity={1 - i * 0.105}>
                <circle cx={x} cy="104" r={r} stroke="#000" strokeOpacity="0.34" />
                <circle cx={x} cy="104.34" r={r} stroke="#fff" strokeOpacity="0.3" />
              </g>
            ))}
          </g>
        </svg>
      )}
      {shown && contain && !thumb && (
        <span
          aria-hidden
          className="art-backdrop"
          style={{ backgroundImage: `url("${shown.replace(/["\\\n]/g, encodeURIComponent)}")` }}
        />
      )}
      <AnimatePresence initial={false}>
        {shown && (
          <motion.img
            key={shown}
            src={shown}
            alt=""
            draggable={false}
            decoding="async"
            fetchPriority={thumb ? 'low' : 'high'}
            onLoad={() => rememberLoaded(shown)}
            onError={() => setBroken(shown)}
            initial={{ opacity: 0 }}
            animate={{ opacity: 1 }}
            exit={{ opacity: 0 }}
            transition={{ duration: 0.28 }}
            className={contain ? (thumb ? 'absolute inset-0 m-auto w-full' : 'art-slide') : 'absolute inset-0 size-full object-cover'}
          />
        )}
      </AnimatePresence>
      {!shown && (
        <span
          className="relative leading-none tracking-[-0.02em] text-[var(--ink-primary)] [text-shadow:0_1px_1px_rgb(0_0_0/0.28),0_6px_22px_rgb(0_0_0/0.34)]"
          style={{
            fontSize: text.length > 3 ? '21cqmin' : '34cqmin',
            fontWeight: thumb ? 500 : 300,
          }}
        >
          {text}
        </span>
      )}
      {!shown && <span aria-hidden className="dither pointer-events-none absolute inset-0" />}
    </div>
  );
});
